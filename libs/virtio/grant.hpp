#pragma once
#include <stdint.h>

namespace virtio {
// The trusted host resolves the physical device and maps only granted
// resources. A driver never constructs a VA from a bus address or an ISA.
struct Region {
  uint64_t va, bytes;
  bool valid(uint64_t minimum, unsigned alignment) const {
    return va && !(va % alignment) && bytes >= minimum &&
           bytes <= UINT64_MAX - va;
  }
  bool overlaps(Region b) const {
    return va < b.va + b.bytes && b.va < va + bytes;
  }
};

struct Grant {
  uint64_t words[16];
  static constexpr uint64_t magic = 0x31445647;
  static constexpr uint64_t mmio = 1, pci = 2;
  uint64_t generation() const { return words[1]; }
  uint64_t device() const { return words[2]; }
  uint64_t transport() const { return words[3]; }
  uint64_t multiplier() const { return words[5]; }
  Region region(unsigned i) const {
    return {words[6 + 2 * i], words[7 + 2 * i]};
  }
  // Snapshot the call page. The resident state must not borrow its words.
  void copy(const uint64_t *source) {
    for (unsigned i = 0; i < 16; ++i)
      words[i] = source[i];
  }
  bool same(const Grant &b) const {
    for (unsigned i = 0; i < 16; ++i)
      if (words[i] != b.words[i])
        return false;
    return true;
  }
  bool separate(Region span) const {
    for (unsigned i = 0; i < (transport() == pci ? 4u : 1u); ++i)
      if (region(i).overlaps(span))
        return false;
    return true;
  }
  bool valid(uint64_t expected) const {
    if (words[0] != magic || !generation() || device() != expected ||
        (expected != 1 && expected != 2) || words[4] > UINT32_MAX || !words[15])
      return false;
    const uint64_t config = expected == 1 ? 12 : 8;
    if (transport() == mmio) {
      if (multiplier() || !region(0).valid(0x100 + config, 4))
        return false;
      for (unsigned i = 8; i <= 14; ++i)
        if (words[i])
          return false;
      return true;
    }
    // Only modern PCI devices with 16-bit notifications are negotiated.
    // A zero multiplier shares a single doorbell among all queues.
    const auto m = multiplier();
    if (transport() != pci || words[14] > UINT32_MAX || m > UINT32_MAX ||
        m == 1 || (m & (m - 1)) || !region(0).valid(56, 4) ||
        !region(1).valid(2, 2) || !region(2).valid(1, 1) ||
        !region(3).valid(config, 4))
      return false;
    for (unsigned i = 0; i < 4; ++i)
      for (unsigned j = 0; j < i; ++j)
        if (region(i).overlaps(region(j)))
          return false;
    return true;
  }
};
static_assert(sizeof(Grant) == 128);
} // namespace virtio
