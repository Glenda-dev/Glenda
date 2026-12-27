// All calls run on logical CPU 0. No auxiliary CPU can submit an Idle
// descriptor and no extra command is needed to release one.
static unsigned idle_phase;
static uint64_t idle_observed, idle_deadline;

static int idle_probe(uint64_t *frame) {
  struct khi_event e;
  if (khi_event_read(&ctx, &e) || e.cpu_gen != 1)
    return -110;
  switch (idle_phase++) {
  case 0:
    if (e.pending)
      return -111;
    idle_observed = e.seq;
    return command(frame, KHI_IPI, 0, 1, 0x24, 0, 0, 0);
  case 1:
    if (e.seq == idle_observed || !(e.pending & 8))
      return -112;
    return direct(frame, KHI_IDLE, idle_observed, UINT64_MAX, 0, 0);
  case 2:
    if (!(e.pending & 8))
      return -113;
    return command(frame, KHI_EVENT_ACK, 0, 1, e.seq, 9, ctx.reaped, 0);
  case 3:
    if (e.pending)
      return -114;
    idle_deadline = clock_now(frame) + ctx.counter_hz / 50;
    idle_observed = e.seq;
    return direct(frame, KHI_IDLE, e.seq, idle_deadline, 0, 0);
  case 4:
    if (e.pending || e.seq != idle_observed || clock_now(frame) < idle_deadline)
      return -115;
    ctx.masked = 4;
    idle_deadline = clock_now(frame) + ctx.counter_hz / 20;
    return command(frame, KHI_TIMER, 0, 1, idle_deadline, 0, 0, 0);
  case 5:
    return command(frame, KHI_EVENT_ACK, 0, 1, e.seq, 1, ctx.reaped, 0);
  case 6:
    if (e.pending || e.deadline != idle_deadline)
      return -116;
    idle_observed = e.seq;
    return direct(frame, KHI_IDLE, e.seq, UINT64_MAX, 0, 0);
  case 7:
    if (!(e.pending & 4) || e.seq == idle_observed || (khi_visible(&ctx) & 4))
      return -117;
    ctx.masked = 0;
    if (!(khi_visible(&ctx) & 4))
      return -118;
    return command(frame, KHI_EVENT_ACK, 0, 1, e.seq, 4, 0, 0);
  case 8:
    if (e.pending || e.deadline != UINT64_MAX)
      return -119;
    idle_observed = e.seq;
    return direct(frame, KHI_IDLE, e.seq, UINT64_MAX, 0, 0);
  case 9:
    if (e.pending || e.seq != idle_observed)
      return -120;
    return console(frame, LABEL "Idle stale IPI finite masked timer recall no self-wake\n");
  default:
    return -121;
  }
}
