#pragma once
#include <stddef.h>
#include <virtio/split.hpp>

namespace virtio {
enum class StartResult {
  ok,
  busy,
  invalidMapping,
  wrongDevice,
  resetTimeout,
  statusRejected,
  invalidFeatures,
  featuresRejected,
  queueUnavailable,
  queueRejected,
  unstableConfig
};

// IO provides ordered little-endian read32/write32 over an exclusively
// granted register window. Writes must order preceding coherent DMA stores
// before device access, including QueueReady and QueueNotify.
template <class IO> class BlockMmio {
  IO &io;
  bool running{};
  bool identified{};
  static constexpr unsigned status = 0x70;
  bool advance(uint32_t value) {
    io.write32(status, value);
    return io.read32(status) == value;
  }
  void pair(unsigned offset, uint64_t value) {
    io.write32(offset, uint32_t(value));
    io.write32(offset + 4, uint32_t(value >> 32));
  }
  StartResult fail(StartResult reason) {
    io.write32(status, io.read32(status) | 128);
    return reason;
  }

public:
  explicit BlockMmio(IO &registers) : io(registers) {}
  BlockMmio(const BlockMmio &) = delete;
  BlockMmio &operator=(const BlockMmio &) = delete;

  // Retain all mappings after any failure until reset is confirmed.
  bool reset() {
    if (!identified)
      return false;
    running = false;
    io.write32(status, 0);
    for (unsigned n = 0; n < 1024; ++n)
      if (!io.read32(status))
        return true;
    return false;
  }

  // Supply a fresh zeroed split ring in a contiguous, authorized DMA
  // mapping. The driver selects supported features from the offered mask.
  template <uint16_t N, class Select>
  StartResult start(size_t span, uint64_t base, bool translated, Select select,
                    uint64_t &accepted, uint64_t &sectors, uint16_t *chosen = nullptr) {
    using Ring = Split<N>;
    if (running)
      return StartResult::busy;
    if (span < 0x108 || base % alignof(Ring) ||
        base > UINT64_MAX - sizeof(Ring))
      return StartResult::invalidMapping;
    if (io.read32(0) != 0x74726976 || io.read32(4) != 2 || io.read32(8) != 2)
      return StartResult::wrongDevice;
    identified = true;
    if (!reset())
      return StartResult::resetTimeout;
    if (!advance(1) || !advance(3))
      return fail(StartResult::statusRejected);
    io.write32(0x14, 0);
    uint64_t offered = io.read32(0x10);
    io.write32(0x14, 1);
    offered |= uint64_t(io.read32(0x10)) << 32;
    const uint64_t features = select(offered);
    if (!(features & version1) || (features & ~offered) ||
        (translated && !(features & access_platform)))
      return fail(StartResult::invalidFeatures);
    for (unsigned i = 0; i < 2; ++i) {
      io.write32(0x24, i);
      io.write32(0x20, uint32_t(features >> (32 * i)));
    }
    if (!advance(11))
      return fail(StartResult::featuresRejected);
    io.write32(0x30, 0);
    // Only a client using the negotiated modulus can opt into a smaller
    // ring. Addresses stay disjoint in the preallocated maximum layout.
    const uint32_t maximum = io.read32(0x34);
    uint16_t size = N;
    if (chosen)
      while (size > 4 && size > maximum)
        size >>= 1;
    if (io.read32(0x44) || maximum < size)
      return fail(StartResult::queueUnavailable);
    io.write32(0x38, size);
    pair(0x80, base + offsetof(Ring, desc));
    pair(0x90, base + offsetof(Ring, avail));
    pair(0xa0, base + offsetof(Ring, used));
    io.write32(0x44, 1);
    if (io.read32(0x44) != 1)
      return fail(StartResult::queueRejected);
    for (unsigned n = 0; n < 16; ++n) {
      const auto generation = io.read32(0xfc);
      uint64_t capacity = io.read32(0x100);
      capacity |= uint64_t(io.read32(0x104)) << 32;
      if (generation != io.read32(0xfc))
        continue;
      if (!advance(15))
        return fail(StartResult::statusRejected);
      if (chosen)
        *chosen = size;
      accepted = features;
      sectors = capacity;
      running = true;
      return StartResult::ok;
    }
    return fail(StartResult::unstableConfig);
  }

  bool ready() const { return running && io.read32(status) == 15; }

  bool notify() {
    if (!ready())
      return false;
    return kick(io, 0);
  }
  uint32_t acknowledge() {
    if (!running)
      return 0;
    const auto bits = io.read32(0x60) & 3;
    if (bits)
      io.write32(0x64, bits);
    return bits;
  }
};
} // namespace virtio
