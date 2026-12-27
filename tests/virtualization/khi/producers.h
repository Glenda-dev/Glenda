// Exercise publication from two real task continuations. The adapter owns
// completion mailboxes even after the submitting task returns.
static uint64_t ticket_b, before_b, sequence_a, sequence_b;
static unsigned producer_phase;

int khi_producer(unsigned task, unsigned resume) {
  struct khi_event event;
  if (!task && !resume)
    return 0;
  if (khi_event_read(&ctx, &event))
    return -1;
  if (!resume) {
    before_b = ctx.published;
    return khi_prepare(&ctx, &ticket_b, KHI_DEVICE_NEXT, ctx.instance,
                       ctx.generation, event.catalog, 1, 0, 0);
  }
  if (!task) {
    uint64_t ticket_a, ignored;
    if (!ticket_b || ctx.published != ctx.reaped ||
#ifdef KHI_MACH
        ctx.published < before_b + 2 || // Timer and EventAck passed B.
#else
        ctx.published != before_b ||
#endif
        khi_prepare(&ctx, &ticket_a, KHI_DEVICE_NEXT, ctx.instance,
                    ctx.generation, event.catalog, 0, 0, 0) ||
        ticket_a == ticket_b || khi_commit(&ctx, ticket_a, &sequence_a) ||
        khi_commit(&ctx, ticket_a, &ignored) != -8)
      return -2;
    return 0;
  }
  if (!sequence_a || khi_commit(&ctx, ticket_b, &sequence_b) ||
      sequence_b != sequence_a + 1 || ctx.reaped + 2 != sequence_b)
    return -3;
  producer_phase = 1;
  return 0;
}

static int collect_producers(uint64_t *frame) {
  uint64_t r[8];
#ifdef KHI_LATE
  // Device 2 was detached before B captured the fresh catalog.
  const uint64_t after_console = 3;
#else
  const uint64_t after_console = 2;
#endif
  switch (producer_phase++) {
  case 1:
    if (khi_reap(&ctx, r) != -7)
      return -80;
    break;
  case 2:
    if (khi_reap(&ctx, r) || r[0] != sequence_b || r[1] ||
        r[2] != after_console ||
        khi_reap(&ctx, r) || r[0] != sequence_a || r[1] || r[2] != 1 ||
        khi_reap(&ctx, r) != -7)
      return -81;
    break;
  case 3:
    if (ctx.published != ctx.reaped || khi_reap(&ctx, r) != -7)
      return -82;
    producer_phase = 0;
    return console(frame, "KHI producers staged=B release=AB used=BA notify=1 duplicate=empty\n");
  default:
    return -83;
  }
  return direct(frame, KHI_NOTIFY, 0, ctx.generation, 0, ctx.generation);
}
