// The second sector copy is the reference read from this authorized volume.
// A fresh descriptor deliberately reuses the same ring and first buffer.
static unsigned rebinding;
#ifdef KHI_LATE
enum { rebind_steps = 32 };
#else
enum { rebind_steps = 13 };
#endif
static int rebind_block(uint64_t *f) {
  static struct receipt reset;
  volatile uint8_t *disk = khi_view(&ctx, DISK, 2560);
  uint16_t *used = khi_view(&ctx, DISK + 256, 68);
  struct khi_event event;
#ifdef KHI_LATE
  static unsigned delayed;
  if (!rebinding) {
    switch (delayed++) {
    case 0:
      *(uint16_t *)khi_view(&ctx, DISK + 128, 2) = 1; // suppress interrupt
      return read_sector(f, 2, 1);
    case 1:
      if (khi_acquire(used + 1) != 2 || disk[400] != 0xff)
        return -122;
      return direct(f, KHI_YIELD, 0, 0, 0, 0);
    case 2:
      if (khi_acquire(used + 1) != 3 || disk[400])
        return -123;
      for (unsigned i = 1536; i < 2048; ++i)
        if (disk[i] != disk[i - 512])
          return -124;
      return read_sector(f, 3, 1);
    case 3:
      if (khi_acquire(used + 1) != 3 || disk[400] != 0xff)
        return -125;
      break;
    default:
      return -126;
    }
  }
#endif
  switch (rebinding++) {
  case 0:
    return slow_request(f, KHI_DEVICE_STATE, 2, 1, 2);
  case 1:
    if (khi_reap(&ctx, previous) || previous[1] != 1 ||
        previous[0] != ctx.published || !previous[2])
      return -90;
    reset = (struct receipt){previous[2], previous[0]};
    return command(f, KHI_POLL, reset.id, ctx.generation, reset.seq, 0, 0, 0);
  case 2:
    if (previous[2] != 1 || previous[6] != 2 ||
        khi_event_read(&ctx, &event) || event.catalog != 67)
      return -91;
    return command(f, KHI_FORGET, reset.id, ctx.generation, reset.seq, 0, 0, 0);
  case 3:
    for (unsigned i = 0; i < 1024; ++i)
      disk[i] = 0;
    return command(f, KHI_FEATURES, 2, 2, VERSION_1, 0, 0, 0);
  case 4:
    return command(f, KHI_QUEUE_SET, 2, 2, 8ull << 32, DISK, DISK + 128,
                   DISK + 256);
  case 5:
    if (previous[2] != 1)
      return -92;
    return command(f, KHI_DEVICE_STATE, 2, 2, 1, 0, 0, 0);
  case 6:
    if (previous[2] != 3 || previous[6] != 2)
      return -93;
    // Stage a valid chain under the new binding but kick the old one.
    return read_sector(f, 0, 1);
  case 7:
  case 8:
    if (khi_acquire(used + 1) || disk[400] != 0xff)
      return -94;
    for (unsigned i = 512; i < 1024; ++i)
      if (disk[i] != 0xaa)
        return -95;
    return direct(f, KHI_NOTIFY, 2, 2, 0, rebinding == 8 ? 2 : 1);
  case 9:
  case 10:
    if (khi_acquire(used + 1) != 1 || disk[400] ||
        ((uint32_t *)(used + 2))[1] != 513)
      return -96;
    for (unsigned i = 512; i < 1024; ++i)
      if (disk[i] != disk[i + 512])
        return -97;
    if (rebinding == 10)
      return direct(f, KHI_NOTIFY, 2, 2, 0, 1);
    return command(f, KHI_DEVICE_STATE, 2, 2, 0, 0, 0, 0);
  case 11:
    if (!(previous[4] & 1) || previous[6] != 2)
      return -98;
    return command(f, KHI_DEVICE_ACK, 2, 2, previous[5], 1, 0, 0);
  case 12:
    if (previous[2])
      return -99;
#ifdef KHI_LATE
    for (unsigned i = 2048; i < 2560; ++i)
      if (disk[i] != 0x55)
        return -127;
    return console(f, LABEL "deferred sector completed reset retained sentinel\n" LABEL
                   "block reset gen=2 stale=2 untouched=512 used=1 duplicate=empty IRQ acknowledged\n");
#else
    return console(f, LABEL "block reset gen=2 stale=2 untouched=512 used=1 duplicate=empty IRQ acknowledged\n");
#endif
#ifdef KHI_LATE
  case 13:
    // Under generation 2, withhold another read across virtual detach.
    *(uint16_t *)khi_view(&ctx, DISK + 128, 2) = 1;
    return read_sector(f, 1, 2);
  case 14:
    if (khi_acquire(used + 1) != 1 || disk[400] != 0xff)
      return -130;
    return slow_request(f, KHI_DEVICE_STATE, 2, 2, 3);
  case 15:
    if (khi_reap(&ctx, previous) || previous[1] != 1 ||
        previous[0] != ctx.published || previous[2] <= reset.id)
      return -139;
    reset = (struct receipt){previous[2], previous[0]};
    return slow_request(f, KHI_POLL, reset.id, ctx.generation, reset.seq);
  case 16:
    if (khi_reap(&ctx, previous) || previous[1] != 1 ||
        previous[0] != ctx.published || previous[2] != reset.id)
      return -140;
    return slow_request(f, KHI_FORGET, reset.id, ctx.generation, reset.seq);
  case 17:
    if (khi_reap(&ctx, previous) || (int64_t)previous[1] != -5 ||
        previous[0] != ctx.published)
      return -141;
    return command(f, KHI_CANCEL, reset.id, ctx.generation, reset.seq, 0, 0, 0);
  case 18:
    return slow_request(f, KHI_POLL, reset.id, ctx.generation, reset.seq);
  case 19:
  case 20:
    if (khi_reap(&ctx, previous) || (int64_t)previous[1] != -11 ||
        previous[0] != ctx.published)
      return -142;
    if (rebinding == 20)
      return slow_request(f, KHI_POLL, reset.id, ctx.generation, reset.seq);
    return command(f, KHI_FORGET, reset.id, ctx.generation, reset.seq, 0, 0, 0);
  case 21:
    return slow_request(f, KHI_POLL, reset.id, ctx.generation, reset.seq);
  case 22:
    if (khi_reap(&ctx, previous) || (int64_t)previous[1] != -4 ||
        previous[0] != ctx.published)
      return -143;
    return command(f, KHI_DEVICE_STATE, 2, 2, 0, 0, 0, 0);
  case 23:
    if (previous[2] != 3 || previous[6] != 2 ||
        khi_event_read(&ctx, &event) || event.catalog != 67 ||
        khi_acquire(used + 1) != 1 || disk[400] != 0xff)
      return -144;
    return slow_request(f, KHI_DEVICE_STATE, 2, 2, 3);
  case 24:
    if (khi_reap(&ctx, previous) || previous[1] != 1 ||
        previous[0] != ctx.published || previous[2] <= reset.id)
      return -145;
    reset = (struct receipt){previous[2], previous[0]};
    return direct(f, KHI_YIELD, 0, 0, 0, 0);
  case 25:
    return command(f, KHI_POLL, reset.id, ctx.generation, reset.seq, 0, 0, 0);
  case 26:
    if (previous[2] != 5 || previous[4] || previous[6] != 2 ||
        khi_event_read(&ctx, &event) || event.catalog != 68)
      return -132;
    return command(f, KHI_FORGET, reset.id, ctx.generation, reset.seq, 0, 0, 0);
  case 27:
    return command(f, KHI_DEVICE_NEXT, ctx.instance, ctx.generation, 68, 1, 0, 0);
  case 28:
    if (previous[2] != 3 || previous[3] != 66 || previous[4] != 1)
      return -133;
    // This binding is now Closed. No queue callback may be admitted.
    return direct(f, KHI_NOTIFY, 2, 2, 0, 1);
  case 29:
    return direct(f, KHI_YIELD, 0, 0, 0, 0);
  case 30:
    return direct(f, KHI_YIELD, 0, 0, 0, 0);
  case 31:
    if (khi_acquire(used + 1) != 1 || disk[400] != 0xff)
      return -134;
    for (unsigned i = 1024; i < 1536; ++i)
      if (disk[i] != 0x55)
        return -136;
    return console(f, LABEL "detach pending busy cancel polls=2 forgotten restored=2 catalog=67\n" LABEL
                   "block detached catalog=68 next=3 closed used=1 untouched=512\n");
#endif
  default:
    return -100;
  }
}
