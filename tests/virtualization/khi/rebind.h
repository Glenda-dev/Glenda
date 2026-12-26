// The second sector copy is the reference read from this authorized volume.
// A fresh descriptor deliberately reuses the same ring and first buffer.
static unsigned rebinding;
static int rebind_block(uint64_t *f) {
  static struct receipt reset;
  volatile uint8_t *disk = khi_view(&ctx, DISK, 1536);
  uint16_t *used = khi_view(&ctx, DISK + 256, 68);
  struct khi_event event;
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
    return read_sector(f, 0);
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
    return console(f, LABEL "block reset gen=2 stale=2 untouched=512 used=1 duplicate=empty IRQ acknowledged\n");
  default:
    return -100;
  }
}
