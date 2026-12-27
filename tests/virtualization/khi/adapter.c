// A cooperative two-task KHI workload. The only carrier-specific code is
// the entry/return stub. Each yield returns to the original stable stack.
#include "khi.h"

#define RAM 0x40000000ull
#define KHB 0x5fc00000ull
#define CONSOLE 0x5f800000ull
#define VERSION_1 (1ull << 32)

static struct khi_context ctx;
static unsigned phase;
static uint64_t selected;
static uint64_t previous[8];
static int command_outstanding;
#if defined(KHI_MACH)
static uint32_t quantum;
#ifdef KHI_HOSTED
static unsigned user_enabled;
#ifdef KHI_COMMON_RX
static unsigned svc_complete;
#endif
extern int glenda_xnu_user_fault(uint64_t *frame);
#endif
extern uint32_t glenda_xnu_boot(uint64_t now, uint64_t hz, uintptr_t top);
extern int glenda_xnu_step(uint64_t now, uint64_t expiry);
static uint64_t clock_now(uint64_t *frame) {
#ifdef KHI_HOSTED
  return frame[13];
#else
  uint64_t value;
  (void)frame;
  __asm__ volatile("isb; mrs %0,cntvct_el0" : "=r"(value));
  return value;
#endif
}
#define LABEL "XNU Mach: "
#else
static uint64_t cpu_ticks[2];
#define LABEL "KHI fixture: "
#endif

enum { MODE_HARDWARE = 4, MODE_HOSTED = 6 };

static int direct(uint64_t *frame, uint64_t fn, uint64_t a, uint64_t b,
                  uint64_t c, uint64_t d) {
#ifdef KHI_HOSTED
  frame[0] = MODE_HOSTED;
#else
  frame[0] = MODE_HARDWARE;
#endif
  frame[1] = 0;
  frame[2] = fn;
  frame[3] = a;
  frame[4] = b;
  frame[5] = c;
  frame[6] = d;
  return 0;
}

static int command(uint64_t *frame, uint32_t op, uint64_t target, uint64_t gen,
                   uint64_t a, uint64_t b, uint64_t c, uint64_t d) {
  if (khi_submit(&ctx, op, target, gen, a, b, c, d))
    return -7;
  command_outstanding = 1;
  return direct(frame, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
}

static int queue_set(uint64_t *frame, unsigned index) {
  uint64_t base = CONSOLE + 4096 * index;
  return command(frame, KHI_QUEUE_SET, 1, 1, 8ull << 32 | index, base,
                 base + 128, base + 256);
}

static int console(uint64_t *frame, const char *msg) {
  const uint64_t base = CONSOLE + 4096;
  struct khi_desc *desc = khi_view(&ctx, base, 16);
  uint16_t *avail = khi_view(&ctx, base + 128, 20);
  uint16_t *used = khi_view(&ctx, base + 256, 68);
  char *out = khi_view(&ctx, CONSOLE + 8192, 512);
  uint16_t idx = khi_acquire(avail + 1);
  if (idx != khi_acquire(used + 1))
    return -8;
  unsigned n = 0;
  while (msg[n] && n < 511) {
    out[n] = msg[n];
    ++n;
  }
  *desc = (struct khi_desc){CONSOLE + 8192, n, 0, 0};
  avail[2 + idx % 8] = 0;
  khi_publish(avail + 1, idx + 1);
  return direct(frame, KHI_NOTIFY, 1, 1, 1, 1);
}

#ifdef KHI_MACH
#include "resident.h"
#endif

#ifdef KHI_COMMON_RX
#include "boot_probe.h"
// Compare the complete stream of replies, including errors and out-of-order
// completions. This checksum is test telemetry, never an integrity decision.
static uint64_t replies, checksum = 14695981039346656037ull;
extern int __real_khi_reap(struct khi_context *, uint64_t[8]);
int __wrap_khi_reap(struct khi_context *c, uint64_t reply[8]) {
  int rc = __real_khi_reap(c, reply);
  if (!rc) {
    const unsigned char *bytes = (const unsigned char *)reply;
    for (unsigned i = 0; i < 64; ++i)
      checksum = (checksum ^ bytes[i]) * 1099511628211ull;
    ++replies;
  }
  return rc;
}

static int reply_report(uint64_t *frame) {
  if (!replies || replies != ctx.reaped || replies != ctx.published)
    return -137;
  static char line[] = "KHI responses=0000000000000000 fnv64=0000000000000000\n";
  static const char digits[] = "0123456789abcdef";
  for (unsigned i = 0; i < 16; ++i) {
    line[14 + i] = digits[replies >> (60 - i*4) & 15];
    line[37 + i] = digits[checksum >> (60 - i*4) & 15];
  }
  return console(frame, line);
}
#endif

// Hold every reset receipt while the independent control and data queues
// are saturated. Only the network device is reset. Device 1 and 2 retain
// their original bindings throughout.
struct receipt { uint64_t id, seq; };
static struct receipt records[64];
static unsigned filling, releasing;
static uint64_t catalog = 1;
static int slow_request(uint64_t *f, uint32_t op, uint64_t target,
                        uint64_t generation, uint64_t arg) {
  if (khi_submit(&ctx, op, target, generation, arg, 0, 0, 0))
    return -70;
  return direct(f, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
}

static int fill_records(uint64_t *f) {
  struct khi_event event;
  unsigned i = filling++;
  if (i && (khi_reap(&ctx, previous) || previous[0] != ctx.published))
    return -71;
  if (i && i <= 64) {
    if (previous[1] != 1 || !previous[2] ||
        (i > 1 && previous[2] <= records[i - 2].id))
      return -72;
    records[i - 1] = (struct receipt){previous[2], previous[0]};
    if (khi_event_read(&ctx, &event) || event.catalog != i + 1 ||
        (event.pending & 80) != 80)
      return -73;
    catalog = event.catalog;
  }
  if (i <= 64)
    return slow_request(f, KHI_DEVICE_STATE, 3, catalog, 2);
  switch (i) {
  case 65:
    if ((int64_t)previous[1] != -6 || previous[2])
      return -74;
    return slow_request(f, KHI_DEVICE_STATE, 3, catalog, 0);
  case 66:
    if (previous[1] || previous[2] != 1 || previous[6] != 65)
      return -75;
    return slow_request(f, KHI_POLL, records[0].id, ctx.generation,
                        records[1].seq);
  case 67:
    if ((int64_t)previous[1] != -4)
      return -76;
    return slow_request(f, KHI_CANCEL, records[0].id, ctx.generation,
                        records[0].seq);
  case 68:
    if (previous[1])
      return -77;
    return slow_request(f, KHI_POLL, records[0].id, ctx.generation,
                        records[0].seq);
  case 69:
    if (previous[1] || previous[2] != 1 || previous[6] != 2)
      return -78;
    return direct(f, KHI_YIELD, 0, 0, 0, 0);
  default:
    return -79;
  }
}

static int free_records(uint64_t *f) {
  unsigned i = releasing++;
  if (i && i != 133 && (khi_reap(&ctx, previous) || previous[0] != ctx.published))
    return -80;
  if (i <= 128) {
    if (i && previous[1])
      return -81;
    if ((i & 1) && (previous[2] != 1 || previous[3] != 1 ||
                    previous[4] || previous[5] != 1 || previous[6] != i / 2 + 2))
      return -82;
    const struct receipt *r = &records[i < 128 ? i / 2 : 0];
    return slow_request(f, i & 1 ? KHI_FORGET : KHI_POLL, r->id,
                        ctx.generation, r->seq);
  }
  switch (i) {
  case 129:
    if ((int64_t)previous[1] != -4)
      return -83;
    return slow_request(f, KHI_DEVICE_STATE, 3, catalog, 2);
  case 130:
    if (previous[1] != 1 || previous[2] <= records[63].id)
      return -84;
    records[0] = (struct receipt){previous[2], previous[0]};
    return slow_request(f, KHI_POLL, records[0].id, ctx.generation,
                        records[0].seq);
  case 131:
    if (previous[1] || previous[6] != 66)
      return -85;
    return slow_request(f, KHI_FORGET, records[0].id, ctx.generation,
                        records[0].seq);
  case 132: {
    struct khi_event event;
    if (previous[1] || khi_event_read(&ctx, &event) || event.catalog != 66)
      return -86;
    return command(f, KHI_EVENT_ACK, 0, 1, event.seq, 81, ctx.reaped, 0);
  }
  case 133:
    return console(f, LABEL "slow 64 Poll Forget stale checked reused=1\n");
  default:
    return -87;
  }
}

// Only descriptors for the control queue are consumed. The data queues
// and the direct entry must still make progress under full pressure.
static int reserve_commands(unsigned count) {
  if (ctx.published != ctx.reaped || count == 0 || count > 32)
    return -50;
  for (unsigned i = 0; i < count; ++i)
    if (khi_submit(&ctx, KHI_DEVICE_NEXT, ctx.instance, ctx.generation, catalog, 0,
                   0, 0))
      return -51;
  if (count == 32 && khi_submit(&ctx, KHI_IPI, 0, 1, 1, 0, 0, 0) != -7)
    return -52;
  return 0;
}

static int drain_commands(void) {
  const uint16_t *avail = khi_view(&ctx, ctx.avail, 132);
  const uint16_t *used = khi_view(&ctx, ctx.used, 516);
  uint64_t first = ctx.reaped + 1;
  uint32_t seen = 0;
  while (ctx.reaped < ctx.published) {
    if (khi_reap(&ctx, previous) || previous[1] ||
        previous[0] < first || previous[0] > ctx.published ||
        previous[0] - first >= 32 || previous[2] != 1 || previous[3] != 1 ||
        previous[4] != 3)
      return -56;
    uint32_t bit = 1u << (previous[0] - first);
    if (seen & bit)
      return -57;
    seen |= bit;
  }
  if (khi_acquire(avail + 1) != (uint16_t)ctx.published ||
      khi_acquire(used + 1) != (uint16_t)ctx.reaped ||
      khi_reap(&ctx, previous) != -7)
    return -61;
  return 0;
}

#ifdef KHI_MACH
// The scratch volume is read twice into independently seeded buffers while
// task A waits. No persistent writes are required for this boot check.
#define DISK 0x5f900000ull
static int read_sector(uint64_t *f, unsigned sequence, uint64_t binding) {
  struct khi_desc *d = khi_view(&ctx, DISK, 48);
  uint16_t *avail = khi_view(&ctx, DISK + 128, 20);
  uint8_t *buf = khi_view(&ctx, DISK + 512 + sequence * 512, 512);
  for (unsigned i = 0; i < 512; ++i)
    buf[i] = sequence ? 0x55 : 0xaa;
  *(uint8_t *)khi_view(&ctx, DISK + 400, 1) = 0xff;
  d[0] = (struct khi_desc){DISK + 384, 16, 1, 1};
  d[1] = (struct khi_desc){DISK + 512 + sequence * 512, 512, 3, 2};
  d[2] = (struct khi_desc){DISK + 400, 1, 2, 0};
  avail[2 + sequence] = 0;
  khi_publish(avail + 1, sequence + 1);
  return direct(f, KHI_NOTIFY, 2, binding, 0, 1);
}

#ifdef KHI_REBIND
#include "rebind.h"
#endif
static int storage(uint64_t *f) {
  static unsigned step;
  switch (step++) {
  case 0:
    for (unsigned i = 0; i < 4096; ++i)
      ((volatile uint8_t *)khi_view(&ctx, DISK, 4096))[i] = 0;
    return command(f, KHI_DEVICE_NEXT, ctx.instance, ctx.generation, catalog, 1, 0,
                   0);
  case 1:
    if (previous[2] != 2 || previous[3] != 1 || previous[4] != 2 ||
        previous[5] != 1 || previous[6] != 1 || !(previous[7] & VERSION_1))
      return -21;
    return command(f, KHI_DEVICE_INFO, 2, 1, 0, 0, 0, 0);
  case 2:
    if (previous[3] < 8 || !previous[4])
      return -22;
    return command(f, KHI_FEATURES, 2, 1, VERSION_1, 0, 0, 0);
  case 3:
    return command(f, KHI_QUEUE_SET, 2, 1, 8ull << 32, DISK, DISK + 128,
                   DISK + 256);
  case 4:
    return command(f, KHI_DEVICE_STATE, 2, 1, 1, 0, 0, 0);
  case 5:
    if (previous[2] != 3)
      return -23;
    if (reserve_commands(32))
      return -63;
    return read_sector(f, 0, 1);
  case 6:
  case 7: {
    uint16_t *used = khi_view(&ctx, DISK + 256, 68);
    unsigned count = step - 6;
    if (khi_acquire(used + 1) != count ||
        *(uint8_t *)khi_view(&ctx, DISK + 400, 1) ||
        ((uint32_t *)(used + 2))[2 * count - 1] != 513)
      return -24;
    if (khi_reap(&ctx, previous) != -7 || !(khi_visible(&ctx) & 2))
      return -64;
    if (count == 1)
      return read_sector(f, 1, 1);
    uint8_t *buf = khi_view(&ctx, DISK + 512, 1024);
    for (unsigned i = 0; i < 512; i++)
      if (buf[i] != buf[i + 512])
        return -25;
    return direct(f, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
  }
  case 8:
    if (drain_commands())
      return -65;
    return command(f, KHI_DEVICE_STATE, 2, 1, 0, 0, 0, 0);
  case 9:
    if (!(previous[4] & 1))
      return -26;
    return command(f, KHI_DEVICE_ACK, 2, 1, previous[5], 1, 0, 0);
  case 10:
    if (previous[2])
      return -27;
    return console(f, LABEL "full 32 independent block reads=2 IRQ visible\n" LABEL
                   "block read verified IRQ acknowledged\n");
  default:
    ++phase;
    return direct(f, KHI_YIELD, 0, 0, 0, 0);
  }
}
#endif

// All 32 descriptor pairs are occupied until the final doorbell. Passing
// control back or notifying the independent console may not consume them.
static unsigned pressure;
static int full_ring(uint64_t *frame) {
  struct khi_event e;
  uint16_t *used = khi_view(&ctx, CONSOLE + 4096 + 256, 68);
  switch (pressure++) {
  case 0:
    if (ctx.published != ctx.reaped || khi_acquire(used + 1) != 1)
      return -50;
    int err = reserve_commands(32);
    if (err)
      return err;
    return direct(frame, KHI_YIELD, 0, 0, 0, 0);
  case 1:
    if (khi_event_read(&ctx, &e) || khi_reap(&ctx, previous) != -7)
      return -53;
    return direct(frame, KHI_IDLE, e.seq, 0, 0, 0);
  case 2:
    return console(frame, LABEL "slow 64 NoResource Poll Cancel immutable\n" LABEL
                   "full 32 Yield Idle console progress\n");
  case 3:
    if (khi_acquire(used + 1) != 2 || khi_reap(&ctx, previous) != -7 ||
        !(khi_visible(&ctx) & 2))
      return -54;
    return direct(frame, KHI_NOTIFY, 1, 1, 1, 1);
  case 4:
    if (khi_acquire(used + 1) != 2 || khi_reap(&ctx, previous) != -7)
      return -55;
    return direct(frame, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
  case 5:
    return direct(frame, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
  case 6: {
    int err = drain_commands();
    if (err)
      return err;
    return console(frame, LABEL "full 32 unique completions drained\n");
  }
  default:
    return -58;
  }
}

#ifdef KHI_WRAP
// Traverse the real ring. Publish single requests at its 16-bit rollover
// so both endpoints check the zero and the following index independently.
static int cross_wrap(uint64_t *frame) {
  int err = drain_commands();
  if (err)
    return err;
  if (ctx.reaped == 65537)
    return console(frame, LABEL "avail used 65535 0 1 seq=65537\n");
  unsigned n = ctx.published < 65535 ? 65535 - ctx.published : 1;
  err = reserve_commands(n > 32 ? 32 : n);
  if (err)
    return err;
  return direct(frame, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
}
#endif

#ifdef KHI_CHANNELS
#include "exports.h"
#endif
#ifdef KHI_IDLE_TEST
#include "idle.h"
#endif
#ifdef KHI_PRODUCERS
#include "producers.h"
#endif
static int step(uint64_t *frame, uintptr_t ram, const void *block,
                uint64_t size) {
  struct khi_event event;
  if (!phase) {
#ifdef KHI_COMMON_RX
    if (boot_probe(ram, block, size))
      return -138;
#endif
    if (khi_open(&ctx, ram, block, size) || khi_event_read(&ctx, &event) ||
        event.seq != 1 || event.flags != 1 || event.cpu_gen != 1)
      return -1;
    for (unsigned i = 0; i < 8192; ++i)
      ((volatile unsigned char *)khi_view(&ctx, CONSOLE, 8192))[i] = 0;
  }
#ifdef KHI_REBIND
#ifdef KHI_LATE
  else if (rebinding == 29) {
    if (frame[0] || (int64_t)frame[2] != -8)
      return -135;
  }
#endif
  else if (rebinding == 7 || rebinding == 8) {
    if (frame[0] || (int64_t)frame[2] != -4)
      return -108;
  }
#endif
  else if (frame[0] != 0 || frame[2] != 0)
    return -2;
  if (command_outstanding) {
    if (khi_reap(&ctx, previous) || previous[1])
      return -3;
    command_outstanding = 0;
  }
#ifdef KHI_IDLE_TEST
  if (phase == 13 && idle_phase < idle_steps)
    return idle_probe(frame);
#endif
  if (phase == 7 && filling < 70)
    return fill_records(frame);
#ifdef KHI_MACH
  if (phase == 16 && releasing < 134)
#else
  if (phase == 14 && releasing < 134)
#endif
    return free_records(frame);
#ifdef KHI_REBIND
  if (phase == 16 && rebinding < rebind_steps)
    return rebind_block(frame);
#endif
#ifdef KHI_CHANNELS
#ifdef KHI_MACH
  if ((phase == 16 || phase == 17) && which < 3 &&
      !(phase == 16 && stage == 9 && which == 2))
#else
  if (phase == 14 && which < 3)
#endif
    return drive_exports(frame);
#endif
  if (phase == 7 && pressure < 7)
    return full_ring(frame);
#ifdef KHI_WRAP
  if (phase == 7 && ctx.reaped < 65537)
    return cross_wrap(frame);
#endif
#ifdef KHI_PRODUCERS
  if (producer_phase)
    return collect_producers(frame);
#endif
  switch (phase++) {
  case 0:
    selected = ctx.offered & 31;
#ifdef KHI_CHANNELS
    if ((ctx.offered & 192) != 192)
      return -128;
    selected |= 192;
#endif
    if (ctx.catalog != catalog)
      return -129;
    return command(frame, KHI_ACCEPT, ctx.instance, ctx.generation, selected, 0, 0,
                   0);
  case 1:
    if (previous[2] != selected)
      return -4;
    return command(frame, KHI_DEVICE_NEXT, ctx.instance, ctx.generation, catalog, 0,
                   0, 0);
  case 2:
    if (previous[2] != 1 || previous[3] != 1 || previous[4] != 3 ||
        previous[5] != 1 || previous[6] != 2 || !(previous[7] & VERSION_1))
      return -5;
    return command(frame, KHI_FEATURES, 1, 1, VERSION_1, 0, 0, 0);
  case 3:
    if (previous[2] != VERSION_1)
      return -6;
    return queue_set(frame, 0);
  case 4:
    if (previous[2] != 1)
      return -7;
    return queue_set(frame, 1);
  case 5:
    if (previous[2] != 1)
      return -8;
    return command(frame, KHI_DEVICE_STATE, 1, 1, 1, 0, 0, 0);
  case 6:
    if (previous[2] != 3)
      return -9;
    return console(frame,
#ifdef KHI_COMMON_RX
                   LABEL "KHB1 preflight truncated=416 invalid=11 unchanged=1\n"
#endif
                   LABEL "KHB1 Accept console online\n");
  case 7:
    ctx.masked = 8;
    return command(frame, KHI_IPI, 0, 1, 0x42, 0, 0, 0);
  case 8:
    if (previous[2] != 0x42 || (khi_visible(&ctx) & 8))
      return -10;
    ctx.masked = 0;
    if (!(khi_visible(&ctx) & 8) || khi_event_read(&ctx, &event))
      return -11;
    return command(frame, KHI_EVENT_ACK, 0, 1, event.seq, 8, 0, 0);
  case 9:
    if (khi_visible(&ctx) & 8)
      return -12;
    return command(frame, KHI_DEVICE_STATE, 1, 1, 0, 0, 0, 0);
  case 10:
    if (!(previous[4] & 1))
      return -13;
    return command(frame, KHI_DEVICE_ACK, 1, 1, previous[5], 1, 0, 0);
  case 11:
    if (previous[2] || khi_event_read(&ctx, &event))
      return -14;
    return command(frame, KHI_EVENT_ACK, 0, 1, event.seq, 83, ctx.reaped, 0);
  case 12:
    if (khi_event_read(&ctx, &event) || event.pending)
      return -15;
    return direct(frame, KHI_IDLE, event.seq, 0, 0, 0);
  case 13:
    return console(frame, LABEL "IPI masked retained acknowledged Idle\n");
#ifdef KHI_MACH
  case 14:
    if (!quantum) {
      quantum = glenda_xnu_boot(clock_now(frame), ctx.counter_hz, frame[15]);
      if (!quantum)
        return -32;
      --phase;
      return console(frame, LABEL
                     "kernel_startup_bootstrap SCHED clock online\n" LABEL
                     "kernel_bootstrap KHI profile VM IPC task_create_internal "
                     "online\n" LABEL
                     "kernel_thread_create init_thread retired fixed CTID ledger stack bound CPU bind clock verified\n" LABEL
                     "thread_create_internal A B private ports checked\n" LABEL
                     "rejected SP TLS x18 tagged-PC PSTATE x29 LR FAR ESR FP SIMD unknown-SVC\n");
    }
    __attribute__((fallthrough));
  case 16:
  case 18:
  case 20: {
    unsigned expected = (phase - 15) / 2 + 1;
    int actual = glenda_xnu_step(clock_now(frame), 0);
    if (actual != (int)expected)
      return actual < 0 ? actual : -20;
    switch (expected) {
    case 1:
#if defined(KHI_COMMON_RX) && defined(KHI_HOSTED)
      if (svc_complete)
        return console(frame, LABEL "EL0 mach_timebase_info_trap activity_id=1,3 resumed exited\n" LABEL
                       "task A blocked\n" LABEL
                       "A task holds=2 thread stops=1 APC pending\n");
#endif
      return console(frame, LABEL "task A blocked\n" LABEL
                     "A task holds=2 thread stops=1 APC pending\n");
    case 2:
      return console(frame,
#ifdef KHI_PREEMPT
                     LABEL "B noncooperative stack TLS task restored\n"
#endif
                     LABEL "task B wake A\n" LABEL
                     "A resumed after nested holds mismatched resumes refused\n");
    case 3:
      return console(frame,
#ifdef KHI_REMAP
                     LABEL "A wait stack withdrawn B private A restored TLS checked old leaf cleared\n"
#endif
                     LABEL "task A resumed exited\n");
    default:
      return console(frame,
#ifdef KHI_SIMD
                     LABEL "NEON bytes=520 first=0 A=1 B=2 control=3 retired=0 slot=520 short=denied\n"
#endif
                     LABEL "ARM_THREAD_STATE64 x19-x28 bank cleared restored A=1 B=2 short=denied\n" LABEL
                     "IPC dead names A B private refs=2 underflow denied stale cleared\n" LABEL
                     "Mach activity traps=4 count=0,17 refused target=denied address=denied\n" LABEL
                     "task zone live=1,2,3,2,1 ledgers=2 released=2\n" LABEL
                     "task B resumed exited\n" LABEL
                     "task_terminate_internal abort APC reaped A B\n");
    }
  }
  case 15:
    --phase;
    return storage(frame);
  case 17: {
    static uint64_t deadline;
    static unsigned waits;
    if (!deadline) {
      deadline = clock_now(frame) + quantum;
      --phase;
      return command(frame, KHI_TIMER, 0, 1, deadline, 0, 0, 0);
    }
    if (khi_event_read(&ctx, &event) || !previous[2])
      return -28;
    if (!(event.pending & 4)) {
      if (++waits > 8192)
        return -29;
      --phase;
      return direct(frame, KHI_YIELD, 0, 0, 0, 0);
    }
    if (glenda_xnu_step(clock_now(frame), deadline) != 5)
      return -30;
    phase = 23;
    return command(frame, KHI_EVENT_ACK, 0, 1, event.seq, 4, 0, 0);
  }
  case 23:
    if (khi_visible(&ctx) & 4)
      return -31;
    phase = 18;
    return console(frame, LABEL "timer AST_PREEMPT B requeued\n");
  case 19:
    return direct(frame, KHI_YIELD, 0, 0, 0, 0);
  case 21:
    return resident_report(frame);
  case 22:
#else
  case 14:
  case 15:
  case 16:
  case 17: {
    unsigned task = (phase - 15) & 1;
#ifdef KHI_PRODUCERS
    if (khi_producer(task, cpu_ticks[task]))
      return -84;
#endif
    if (++cpu_ticks[task] == 1)
      return console(frame,
                     task ? "KHI fixture: task B\n" : "KHI fixture: task A\n");
    return direct(frame, KHI_YIELD, 0, 0, 0, 0);
  }
  case 18:
    if (cpu_ticks[0] != 2 || cpu_ticks[1] != 2)
      return -16;
    return console(frame, "KHI fixture: two tasks Yield Leave\n");
  case 19:
#endif
#ifdef KHI_COMMON_RX
    phase = 24;
    return reply_report(frame);
  case 24:
#endif
    return direct(frame, KHI_LEAVE, 2, 0, 0, 0);
  default:
    return -18;
  }
}

#ifdef KHI_HOSTED
__attribute__((section(".text.start")))
uint64_t hosted_entry(uint64_t *frame, uintptr_t ram, uint64_t bytes) {
  extern const uint64_t __bind[];
  extern uint64_t __tls[];
  uintptr_t sp;
  __asm__ volatile("mov %0, sp" : "=r"(sp));
  if (!frame || !ram || ram > UINTPTR_MAX - 0x20000000)
    return 101;
  // A shrink-wrapped prologue can sample the initial empty-stack SP.
  if (sp < frame[14] || sp > frame[15] || (sp & 15))
    return 102;
  if (frame[15] - frame[14] != 65536 || (frame[14] & 4095))
    return 103;
  int check = khi_binding(__bind, (uintptr_t)__tls, bytes);
  if (check)
    return (uint64_t)(int64_t)check;
  if (!phase) {
    __tls[0] = frame[14];
    __tls[1] = frame[15];
    __tls[2] = ram;
  } else if (__tls[0] != frame[14] || __tls[1] != frame[15] || __tls[2] != ram)
    return 2;
#ifdef KHI_MACH
  if (!phase)
    user_enabled = frame[12] == 0x535643;
  if ((!phase && resident_start(frame[15])) || resident_check(frame[15]))
    return 105;
  if (phase == 14 && quantum && user_enabled) {
    if (user_enabled == 1 && (frame[0] || frame[2]))
      return 104;
    user_enabled = 2;
    int rc = glenda_xnu_user_fault(frame);
    if (rc)
      return (uint64_t)(int64_t)rc;
    user_enabled = 0;
#ifdef KHI_COMMON_RX
    // Fold this hosted-only diagnostic into the next console transaction.
    // A separate TX completion would advance every subsequent event ID.
    svc_complete = 1;
    return (uint64_t)(int64_t)direct(frame, KHI_YIELD, 0, 0, 0, 0);
#else
    return (uint64_t)(int64_t)console(
        frame, LABEL "EL0 mach_timebase_info_trap activity_id=1,3 resumed exited\n");
#endif
  }
#endif
  return (uint64_t)(int64_t)step(frame, ram, __bind + 128, bytes);
}
#else
extern int64_t khi_hvc(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t);
void hardware_main(uint64_t block, uint64_t size) {
  extern uint64_t __stack_top[];
  uint64_t frame[16];
  frame[15] = (uintptr_t)__stack_top;
  if (block != KHB)
    return;
#ifdef KHI_MACH
  if (resident_start(frame[15])) {
    khi_hvc(KHI_LEAVE, 4, (uint64_t)-151, 0, 0);
    return;
  }
#endif
  for (;;) {
    int status = step(frame, RAM, (const void *)block, size);
#ifdef KHI_MACH
    if (!status)
      status = resident_check(frame[15]);
#endif
    if (status) {
      khi_hvc(KHI_LEAVE, 4, (uint64_t)(int64_t)status, 0, 0);
      return;
    }
    frame[2] = khi_hvc(frame[2], frame[3], frame[4], frame[5], frame[6]);
    frame[0] = 0;
  }
}
#endif
