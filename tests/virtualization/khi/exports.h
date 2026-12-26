#include "export.h"
static struct export_binding ports[3];
static struct khr_frame *agent_request, *agent_reply;
static unsigned which, stage, tries, bytes;
static int ran_program;
#ifdef KHI_DISORDER
// Request 1 remains private while the second session is delivered and
// cleaned up. Only the actual guest controls the completion order.
static struct export_binding other;
static uint8_t first_reply[80];
static int reordered;
#endif

// The statically linked guest command takes exactly one argument. All
// output goes through its bounded stream. No host interpreter participates.
int khi_program_main(void) {
  static const uint8_t version[] = "KHI guest program 1\n";
  if (ran_program || !agent_request || !agent_reply ||
      ports[2].state != EX_AGENT)
    return -1;
  if (export_finish(&ports[2], agent_reply, agent_request->output, version,
                    sizeof(version) - 1))
    return -2;
  ran_program = 1;
  return 0;
}

static int drive_exports(uint64_t *frame) {
  uint64_t base = 0x5fb00000ull + which * 0x40000ull;
  uint64_t id = 4 + which;
  struct export_binding *port = &ports[which];
  uint64_t gen = port->generation;
  struct khr_frame *q = khi_view(&ctx, base + 8192, sizeof(*q));
  struct khr_frame *r = khi_view(&ctx, base + 16384, sizeof(*r));
  uint16_t *rx = khi_view(&ctx, base + 256, 68);
  uint16_t *tx = khi_view(&ctx, base + 4096 + 256, 68);
  uint16_t *avail = khi_view(&ctx, base + 128, 20);
  uint16_t *send = khi_view(&ctx, base + 4096 + 128, 20);
  struct khi_desc *in = khi_view(&ctx, base, 16);
  struct khi_desc *out = khi_view(&ctx, base + 4096, 16);
  if (!q || !r || !rx || !tx || !in || !out || !avail || !send)
    return -80;
  switch (stage++) {
  case 0: {
    struct khi_event event;
    if (khi_event_read(&ctx, &event))
      return -81;
    return command(frame, KHI_DEVICE_NEXT, ctx.instance, ctx.generation,
                   event.catalog, id - 1, 0, 0);
  }
  case 1:
    if (previous[2] != id || !previous[3] || previous[4] != (which ? 2 : 1) ||
        previous[5] != 3 || previous[6] != 2 || previous[7])
      return -82;
    port->generation = previous[3];
    return command(frame, KHI_DEVICE_INFO, id, port->generation, 0, 0, 0, 0);
  case 2:
    if (previous[2] != 1 || previous[3] != 32 || previous[4] != gen ||
        previous[5] || previous[6] != (which ? 4096 : 65536) ||
        previous[7] != previous[6])
      return -83;
    return command(frame, KHI_FEATURES, id, gen, 0, 0, 0, 0);
  case 3:
    if (previous[2])
      return -84;
    return command(frame, KHI_QUEUE_SET, id, gen, 8ull << 32, base, base + 128,
                   base + 256);
  case 4:
    if (previous[2] != 1)
      return -85;
    return command(frame, KHI_QUEUE_SET, id, gen, 8ull << 32 | 1, base + 4096,
                   base + 4224, base + 4352);
  case 5:
    if (previous[2] != 1)
      return -86;
    return command(frame, KHI_DEVICE_STATE, id, gen, 1, 0, 0, 0);
  case 6:
    if (previous[2] != 3 || previous[6] != gen)
      return -87;
    ++stage;
    __attribute__((fallthrough));
  case 7: {
    uint16_t seq = khi_acquire(avail + 1);
    if (seq != khi_acquire(rx + 1))
      return -88;
    *in = (struct khi_desc){base + 8192, sizeof(*q), 2, 0};
    avail[2 + seq % 8] = 0;
    khi_publish(avail + 1, seq + 1);
    tries = 0;
    return direct(frame, KHI_NOTIFY, id, gen, 0, 1);
  }
  case 8: {
    uint16_t seq = khi_acquire(avail + 1);
    if (seq != khi_acquire(rx + 1)) {
      if (++tries > 64)
        return -89;
      --stage;
      return direct(frame, KHI_NOTIFY, id, gen, 0, 1);
    }
    unsigned slot = (seq - 1) & 7;
    bytes = ((uint32_t *)rx)[2 + slot * 2];
    if (bytes > sizeof(*q) || !bytes)
      return -90;
    if (!which) {
      put_bytes((uint8_t *)r, q, bytes);
      port->state = EX_CLOSED;
    } else {
      struct export_binding *target = port;
#ifdef KHI_DISORDER
      if (id == 5) {
        if (bytes < 64 || q->serial != seq)
          return -104;
        if (seq == 2 || seq == 3)
          target = &other;
      }
#endif
      int action = export_request(target, id, q, bytes, r);
      if (action < 0)
        return -91;
#ifdef KHI_DISORDER
      if (id == 5) {
        if (seq == 1) {
          if (r->business || r->values != 16 || r->token <= 1 || r->output)
            return -105;
          put_bytes(first_reply, r, sizeof(first_reply));
          other.generation = gen;
          other.token_index = 1;
          other.last = 1;
          stage = 7;
          return direct(frame, KHI_YIELD, 0, 0, 0, 0);
        }
        if (seq == 2 && (r->business || r->values != 16 ||
                         other.epoch == port->epoch || other.file == port->file))
          return -106;
        if (seq == 3 && (r->business || other.state != EX_CLOSED ||
                         port->state != EX_FILE || q->session != other.file))
          return -107;
        if (seq == 4 && (!reordered || other.state != EX_CLOSED ||
                         q->session != port->file))
          return -108;
      }
#endif
      if (action == EX_DEFERRED) {
        agent_request = q;
        agent_reply = r;
#ifdef KHI_MACH
        if (phase != 16)
          return -92;
        return direct(frame, KHI_YIELD, 0, 0, 0, 0);
#else
        if (khi_program_main())
          return -93;
#endif
      }
    }
    ++stage;
    __attribute__((fallthrough));
  }
  case 9: {
    if (port->state == EX_AGENT)
      return -94;
    if (which)
      bytes = 64 + r->values + r->output;
    uint16_t seq = khi_acquire(send + 1);
    if (seq != khi_acquire(tx + 1) || bytes > sizeof(*r))
      return -95;
    *out = (struct khi_desc){base + 16384, bytes, 0, 0};
    send[2 + seq % 8] = 0;
    khi_publish(send + 1, seq + 1);
    tries = 0;
    return direct(frame, KHI_NOTIFY, id, gen, 1, 1);
  }
  case 10: {
    uint16_t seq = khi_acquire(send + 1);
    if (seq != khi_acquire(tx + 1)) {
      if (++tries > 64)
        return -96;
      --stage;
      return direct(frame, KHI_NOTIFY, id, gen, 1, 1);
    }
    if (((uint32_t *)tx)[2 + 2 * ((seq - 1) & 7)])
      return -97;
#ifdef KHI_DISORDER
    if (id == 5 && seq == 2) {
      if (reordered || other.state != EX_CLOSED || port->state != EX_FILE)
        return -109;
      reordered = 1;
      put_bytes((uint8_t *)r, first_reply, sizeof(first_reply));
      stage = 9;
      return console(frame, LABEL "KHR1 replies 2 3 1 revoked file closed\n");
    }
#endif
    if (port->state != EX_CLOSED) {
      stage = 7;
      return direct(frame, KHI_YIELD, 0, 0, 0, 0);
    }
    return command(frame, KHI_DEVICE_STATE, id, gen, 0, 0, 0, 0);
  }
  case 11:
    if (previous[2] != 3 || !(previous[4] & 1) || !(khi_visible(&ctx) & 128))
      return -98;
    return command(frame, KHI_DEVICE_ACK, id, gen, previous[5], 1, 0, 0);
  case 12: {
    if (previous[2])
      return -99;
    struct khi_event event;
    if (khi_event_read(&ctx, &event))
      return -100;
    return command(frame, KHI_EVENT_ACK, 0, 1, event.seq, 131, ctx.reaped, 0);
  }
  case 13:
    if (khi_visible(&ctx) & 128)
      return -101;
    ++which;
    stage = 0;
    if (which == 3) {
      if (!ran_program)
        return -102;
      return console(frame, LABEL
                     "KHI tunnel echoed KHR1 file closed program 1 exited\n");
    }
    return direct(frame, KHI_YIELD, 0, 0, 0, 0);
  }
  return -103;
}
