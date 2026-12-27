// Before any descriptor is published, exercise the real adapter on private
// copies of the incoming single-CPU KHB1. Never modify the signed RO page.
static int boot_probe(uintptr_t ram, const void *block, uint64_t bytes) {
  uint64_t sample[52];
  if (!block || ((uintptr_t)block & 7) || bytes != sizeof sample)
    return -1;
  for (unsigned i = 0; i < 52; ++i)
    sample[i] = ((const volatile uint64_t *)block)[i];
  struct khi_context candidate;
  unsigned char *raw = (unsigned char *)&candidate;
  for (unsigned i = 0; i < sizeof candidate; ++i)
    raw[i] = 0xa5;
  for (unsigned n = 0; n < sizeof sample; ++n)
    if (!khi_open(&candidate, ram, sample, n))
      return -2;
  const struct {
    unsigned index;
    uint64_t value;
  } invalid[] = {
      {3, sample[3] | (1ull << 63)}, // unknown required feature
      {5, 0},                        // instance generation
      {6, sample[6] | (1ull << 48)}, // reserved
      {10, sample[11]},              // descriptor and avail alias
      {19, 0},                       // catalog generation
      {20, 1},                       // invalid boot CPU number
      {22, 65},                      // wrong event source
      {23, 3},                       // reserved CPU flag
      {27, 0},                       // image region generation
      {28, sample[24]},              // overlapping RAM and RX
      {50, 4ull | (3ull << 32)},     // writable event page
  };
  for (unsigned i = 0; i < sizeof invalid / sizeof invalid[0]; ++i) {
    unsigned index = invalid[i].index;
    uint64_t prior = sample[index];
    sample[index] = invalid[i].value;
    if (!khi_open(&candidate, ram, sample, sizeof sample))
      return -3;
    sample[index] = prior;
  }
  for (unsigned i = 0; i < sizeof candidate; ++i)
    if (raw[i] != 0xa5)
      return -4;
  // Prove the same base and candidate can accept the unmodified input.
  return khi_open(&candidate, ram, sample, sizeof sample);
}
