// Compare the same freestanding helper linked by ext4 and storage
// with a byte-wise Castagnoli reference, including non-word-aligned bytes.
#include <stdint.h>

extern uint64_t glenda_crc32c_available(void);
extern uint32_t glenda_crc32c(uint32_t, const uint8_t *, uint64_t);

static uint32_t reference(uint32_t crc, const uint8_t *data, uint64_t length) {
  for (uint64_t i = 0; i < length; ++i) {
    crc ^= data[i];
    for (int j = 0; j < 8; ++j)
      crc = (crc >> 1) ^ (0x82f63b78u & -(crc & 1));
  }
  return crc;
}

int check(void) {
  const uint64_t first = glenda_crc32c_available();
  if (glenda_crc32c_available() != first)
    return 5;
  if (first != 1)
    return 3;
  _Alignas(8) uint8_t bytes[4096 + 8];
  for (unsigned i = 0; i < sizeof(bytes); i++)
    bytes[i] = (uint8_t)(31 * i + (i >> 2));
  uint32_t seed = ~0u;
  for (unsigned offset = 0; offset < 8; ++offset) {
    for (unsigned size = 0; size <= 4096; size += size < 128 ? 1 : 128) {
      const uint8_t *start = bytes + offset;
      uint32_t want = reference(seed, start, size);
      if (glenda_crc32c(seed, start, size) != want)
        return 4;
      seed = want;
    }
  }
  return 0;
}
