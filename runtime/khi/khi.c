#include "khi.h"

#define RAM 0x40000000ull
#define BOOT 0x5fc00000ull

_Static_assert(sizeof(struct khi_desc) == 16, "KHI descriptor");
_Static_assert(sizeof(struct khi_event) == 64, "KHI event");

void *khi_view(const struct khi_context *ctx, uint64_t gpa, uint64_t size) {
  if (gpa < RAM || gpa >= BOOT + 0x6000 || size > BOOT + 0x6000 - gpa)
    return NULL;
  return (void *)(ctx->ram + (gpa - RAM));
}

int khi_open(struct khi_context *ctx, uintptr_t ram, const void *block,
             uint64_t length) {
  if (!ctx || !block || !ram || ram > UINTPTR_MAX - 0x20000000 ||
      (ram & 4095) || ((uintptr_t)block & 7) || length != 416)
    return -1;
  const uint64_t *h = block;
  if (h[0] != 0x13142484bull || h[1] != (416ull | 1ull << 32 | 7ull << 48) ||
      (h[2] & 271) != 15 || h[3] != 15 || !h[4] || !h[5] ||
      h[6] != (183ull | 12ull << 16 | 64ull << 32) || h[7] != BOOT || !h[8] ||
      h[9] != (160ull | 192ull << 32) || h[10] != BOOT + 4096 ||
      h[11] != BOOT + 8192 || h[12] != BOOT + 12288 || h[13] != BOOT + 16384 ||
      h[14] != 4096 || h[15] != BOOT + 20480 || h[16] != 64 || h[17] || h[18] || !h[19] ||
      h[20] || h[21] || h[22] != 64 || h[23] != 1)
    return -2;
  const uint64_t *r = h + 24;
  if (r[0] != RAM || !r[1] || (r[1] & 4095) || r[1] > 0x1f800000 ||
      r[2] != (6ull | 5ull << 32) || !r[3] || r[4] != RAM + r[1] ||
      r[5] != BOOT - r[4] || r[6] != (1ull | 3ull << 32) || !r[7])
    return -3;
  uint64_t base = BOOT;
  for (unsigned i = 2; i < 7; ++i) {
    const uint64_t size = i == 3 ? 8192 : 4096;
    const uint64_t access = (i & 1) ? 3 : 1;
    const uint64_t kind = i == 2 ? 2 : (i & 1) ? 3 : 4;
    if (r[4 * i] != base || r[4 * i + 1] != size ||
        r[4 * i + 2] != (kind | access << 32) || !r[4 * i + 3])
      return -4;
    base += size;
  }
  ctx->ram = ram;
  ctx->instance = h[4];
  ctx->generation = h[5];
  ctx->counter_hz = h[8];
  ctx->offered = h[2];
  ctx->catalog = h[19];
  ctx->desc = h[10];
  ctx->avail = h[11];
  ctx->used = h[12];
  ctx->pool = h[13];
  ctx->events = h[15];
  ctx->producer = 0;
  ctx->reservation = ctx->published = ctx->reaped = ctx->masked = 0;
  for (unsigned i = 0; i < 32; ++i)
    ctx->inflight[i] = ctx->prepared[i] = 0;
  return 0;
}

int khi_event_read(const struct khi_context *ctx, struct khi_event *out) {
  const struct khi_event *e = khi_view(ctx, ctx->events, 64);
  const uint64_t stamp = __atomic_load_n(&e->stamp, __ATOMIC_ACQUIRE);
  if (!stamp || (stamp & 1))
    return -7;
  out->stamp = stamp;
#define READ(field) out->field = __atomic_load_n(&e->field, __ATOMIC_RELAXED)
  READ(seq);
  READ(pending);
  READ(deadline);
  READ(catalog);
  READ(cpu_gen);
  READ(flags);
  READ(reserved);
#undef READ
  __atomic_thread_fence(__ATOMIC_ACQUIRE);
  if (__atomic_load_n(&e->stamp, __ATOMIC_ACQUIRE) != stamp)
    return -7;
  if (out->reserved || !out->seq || !out->cpu_gen || (out->flags & ~3ull) ||
      (out->pending & ~255ull))
    return -2;
  return 0;
}

uint64_t khi_visible(const struct khi_context *ctx) {
  struct khi_event event;
  if (khi_event_read(ctx, &event))
    return UINT64_MAX;
  return event.pending & ~ctx->masked;
}

void khi_publish(uint16_t *index, uint16_t value) {
  __atomic_store_n(index, value, __ATOMIC_RELEASE);
}

uint16_t khi_acquire(const uint16_t *index) {
  return __atomic_load_n(index, __ATOMIC_ACQUIRE);
}

static int enter(struct khi_context *ctx) {
  return !__atomic_exchange_n(&ctx->producer, 1, __ATOMIC_ACQUIRE);
}

static int leave(struct khi_context *ctx, int result) {
  __atomic_store_n(&ctx->producer, 0, __ATOMIC_RELEASE);
  return result;
}

static void publish(struct khi_context *ctx, unsigned i) {
  uint16_t *avail = khi_view(ctx, ctx->avail, 132);
  uint64_t *req = khi_view(ctx, ctx->pool + i * 128, 64);
  uint64_t seq = ctx->published + 1;
  req[1] = seq;
  avail[2 + ctx->published % 64] = 2 * i;
  ctx->inflight[i] = ctx->published = seq;
  khi_publish(avail + 1, (uint16_t)seq);
}

static int stage(struct khi_context *ctx, uint64_t *ticket, uint32_t op,
                uint64_t target, uint64_t generation, uint64_t a,
                uint64_t b, uint64_t c, uint64_t d) {
  if (!enter(ctx))
    return -7;
  if (ctx->published == UINT64_MAX || (ticket && ctx->reservation == UINT64_MAX))
    return leave(ctx, -8);
  unsigned i = 0;
  while (i < 32 && (ctx->inflight[i] || ctx->prepared[i]))
    ++i;
  if (i == 32)
    return leave(ctx, -7);
  const uint16_t head = 2 * i;
  const uint64_t slot = ctx->pool + i * 128;
  struct khi_desc *pair = khi_view(ctx, ctx->desc + head * 16, 32);
  uint64_t *req = khi_view(ctx, slot, 64);
  req[0] = op;
  req[1] = 0;
  req[2] = target;
  req[3] = generation;
  req[4] = a;
  req[5] = b;
  req[6] = c;
  req[7] = d;
  pair[0] = (struct khi_desc){slot, 64, 1, head + 1};
  pair[1] = (struct khi_desc){slot + 64, 64, 2, 0};
  if (ticket)
    *ticket = ctx->prepared[i] = ++ctx->reservation;
  else
    publish(ctx, i);
  return leave(ctx, 0);
}

int khi_prepare(struct khi_context *ctx, uint64_t *ticket, uint32_t op,
                uint64_t target, uint64_t generation, uint64_t a,
                uint64_t b, uint64_t c, uint64_t d) {
  if (!ticket)
    return -8;
  return stage(ctx, ticket, op, target, generation, a, b, c, d);
}

int khi_submit(struct khi_context *ctx, uint32_t op, uint64_t target,
               uint64_t generation, uint64_t a, uint64_t b, uint64_t c,
               uint64_t d) {
  return stage(ctx, 0, op, target, generation, a, b, c, d);
}

static int finish(struct khi_context *ctx, uint64_t ticket, uint64_t *seq) {
  if (!enter(ctx))
    return -7;
  for (unsigned i = 0; i < 32; ++i) {
    if (!ticket || ctx->prepared[i] != ticket)
      continue;
    if (seq && ctx->published == UINT64_MAX)
      return leave(ctx, -8);
    ctx->prepared[i] = 0;
    if (seq) {
      publish(ctx, i);
      *seq = ctx->published;
    }
    return leave(ctx, 0);
  }
  return leave(ctx, -8);
}

int khi_commit(struct khi_context *ctx, uint64_t ticket, uint64_t *seq) {
  return seq ? finish(ctx, ticket, seq) : -8;
}

int khi_discard(struct khi_context *ctx, uint64_t ticket) {
  return finish(ctx, ticket, 0);
}

static int reap_locked(struct khi_context *ctx, uint64_t reply[8]) {
  const uint16_t *used = khi_view(ctx, ctx->used, 516);
  const uint16_t n = khi_acquire(used + 1) - (uint16_t)ctx->reaped;
  if (!n)
    return -7;
  if (n > ctx->published - ctx->reaped || n > 32 || used[0])
    return -8;
  const uint32_t *item =
      khi_view(ctx, ctx->used + 4 + 8 * (ctx->reaped % 64), 8);
  const uint32_t head = item[0];
  if (head >= 64 || (head & 1) || item[1] != 64 || !ctx->inflight[head / 2])
    return -8;
  const uint64_t *p = khi_view(ctx, ctx->pool + 64 * head + 64, 64);
  for (unsigned i = 0; i < 8; ++i)
    reply[i] = p[i];
  if (reply[0] != ctx->inflight[head / 2] || (int64_t)reply[1] < -12 ||
      (int64_t)reply[1] > 1)
    return -8;
  ctx->inflight[head / 2] = 0;
  ++ctx->reaped;
  return 0;
}

int khi_reap(struct khi_context *ctx, uint64_t reply[8]) {
  if (!enter(ctx))
    return -7;
  return leave(ctx, reap_locked(ctx, reply));
}

// Locate the trusted copy only after checking its prelinked placement.
// Binding values are selectors for installed local roles, never credentials.
int khi_binding(const uint64_t *b, uintptr_t tls, uint64_t size) {
  if (!b || b[0] != 0x13153484bull)
    return -101;
  if (size != 416 || b[5] != size)
    return -102;
  if (b[4] != (uintptr_t)b + 1024)
    return -103;
  if (b[6] != tls || b[7] != 4096)
    return -104;
  unsigned count = b[1] >> 32, seen = 0;
  if (count < 6 || count > 30 || (uint32_t)b[1] != 64 + 32 * count)
    return -2;
  const uint64_t *khb = b + 128;
  if (khb[4] != b[2] || khb[5] != b[3])
    return -3;
  for (unsigned i = 0; i < count; ++i) {
    const uint64_t *role = b + 8 + 4 * i;
    unsigned kind = role[0];
    if (!kind || kind > 7 || (kind != 5 && role[0] != kind) ||
        (!role[1]) != (kind == 7) || !role[3])
      return -4;
    unsigned rights = kind == 1   ? 0x8800
                      : kind == 2 ? 0x3000
                      : kind == 7 ? 1
                                  : 0x400;
    if (role[2] != rights)
      return -5;
    for (unsigned j = 0; j < i; ++j)
      if (b[8 + j * 4] == role[0])
        return -6;
    seen |= 1u << kind;
  }
  return (seen & 0xde) == 0xde ? 0 : -7;
}
