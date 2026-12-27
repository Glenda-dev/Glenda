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
// The host alone supplies the GVD1 device grant in [64..80).
extern "C" [[gnu::visibility("default")]] uint64_t glenda_entry(uint64_t op,
                                                                uint64_t arg) {
  if (!arg || arg % 8 || arg > UINT64_MAX - 4095)
    return uint64_t(-14);
  auto *p = reinterpret_cast<uint64_t *>(arg);
  static virtio::net::State state;
  virtio::Grant g;
  g.copy(p + 64);
  if (!g.valid(1))
    return uint64_t(-19);
  if (g.transport() == virtio::Grant::pci) {
    virtio::PciIo<1> io(g);
    return virtio::net::dispatch(io, state, p, g, op);
  }
  virtio::MappedIo io(reinterpret_cast<volatile uint32_t *>(g.region(0).va));
  return virtio::net::dispatch(io, state, p, g, op);
}
