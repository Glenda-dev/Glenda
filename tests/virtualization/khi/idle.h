// All calls run on logical CPU 0. No auxiliary CPU can submit an Idle
// descriptor and no extra command is needed to release one.
static unsigned idle_phase, idle_round;
enum { idle_rounds = 8, idle_steps = 17 };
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
    // Hold the last slow receipt as well as every control descriptor.
    // Do not ring the control doorbell until the monitor recalls this CPU.
    if (e.pending || e.deadline != UINT64_MAX || filling != 70 || releasing ||
        !records[63].id || reserve_commands(32))
      return -119;
    idle_observed = e.seq;
    return direct(frame, KHI_IDLE, e.seq, UINT64_MAX, 0, 0);
  case 9:
    if (e.pending || e.seq != idle_observed ||
        ctx.published - ctx.reaped != 32 || khi_reap(&ctx, previous) != -7 ||
        khi_submit(&ctx, KHI_IPI, 0, 1, 1, 0, 0, 0) != -7)
      return -120;
    return direct(frame, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
  case 10:
    if (!(e.pending & 1) || drain_commands())
      return -128;
    return command(frame, KHI_EVENT_ACK, 0, 1, e.seq, 1, ctx.reaped, 0);
  case 11:
    // Suppress the first kick intentionally. Yield is an independent
    // direct call, so the producer must recheck used before retrying.
    if (e.pending || reserve_commands(32))
      return -146;
    idle_observed = e.seq;
    return direct(frame, KHI_YIELD, 0, 0, 0, 0);
  case 12:
    if (e.pending || e.seq != idle_observed ||
        ctx.published - ctx.reaped != 32 || khi_reap(&ctx, previous) != -7)
      return -147;
    return direct(frame, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
  case 13:
    if (!(e.pending & 1) || e.seq == idle_observed || drain_commands())
      return -148;
    idle_observed = e.seq;
    return direct(frame, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
  case 14:
    if (e.seq != idle_observed || drain_commands())
      return -149;
    return command(frame, KHI_EVENT_ACK, 0, 1, e.seq, 1, ctx.reaped, 0);
  case 15:
    if (e.pending)
      return -150;
    if (++idle_round < idle_rounds)
      idle_phase = 11;
    return direct(frame, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
  case 16:
    if (e.pending || idle_round != idle_rounds || drain_commands())
      return -129;
    return console(frame, LABEL "Idle stale IPI finite masked timer recall no self-wake\n"
                   LABEL "Idle recall full=32 slow=64 untouched drained=32\n"
                   LABEL "Idle omitted=8 retries=8 duplicate=8 empty=8 drained=256\n");
  default:
    return -121;
  }
}
