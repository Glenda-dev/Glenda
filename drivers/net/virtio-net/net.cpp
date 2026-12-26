#include "net.hpp"
#include <virtio/mmio.hpp>
#include <virtio/pci.hpp>

// Handle 19. The host supplies an aligned, exclusive call page and pinned
// disjoint grants [2,3] for the Ethernet loan and [26,27,28] for coherent
// contiguous DMA (VA, bytes, bus base). Retain the latter until reset.
// 1 starts and returns little-endian MAC. 2 receives up to [4] bytes or
// -EAGAIN. A short loan drops that frame with -EMSGSIZE. 3 queues [4] bytes,
// returning bytes copied or -EAGAIN. Frames omit FCS. 4 resets. 5 returns
// link up (1) or down (0). 1 and 5 publish MTU, MAC, link in [8..10].
extern "C" [[gnu::visibility("default")]] uint64_t glenda_entry(uint64_t op,
                                                                uint64_t arg) {
  if (!arg || arg % 8 || arg > UINT64_MAX - 4095)
    return uint64_t(-14);
  auto *p = reinterpret_cast<uint64_t *>(arg);
#if defined(__loongarch64)
  using Io = virtio::PciIo<1>;
  constexpr uintptr_t address = 0xffffffffe1c10000ull;
  constexpr unsigned machine = 258;
#elif defined(__x86_64__)
  using Io = virtio::PciIo<1>;
  constexpr uintptr_t address = 0xffffffffe1c10000ull;
  constexpr unsigned machine = 62;
#elif defined(__aarch64__)
  using Io = virtio::MappedIo;
  constexpr uintptr_t address = 0xffffffffe1000200ull;
  constexpr unsigned machine = 183;
#elif defined(__riscv)
  using Io = virtio::MappedIo;
  constexpr uintptr_t address = 0xffffffffe1800000ull;
  constexpr unsigned machine = 243;
#else
#error Unsupported resident target
#endif
  if (p[1] != machine)
    return uint64_t(-19);
  static virtio::net::State state;
  Io io(reinterpret_cast<volatile uint32_t *>(address));
  return virtio::net::Driver<Io>::invoke(io, state, p, op);
}
