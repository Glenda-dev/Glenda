#include "net.hpp"

// The same Driver used by the resident image, with ordered qtest register
// accesses and RAM shared with the QEMU process.
struct Registers {
  uint32_t (*read32)(unsigned);
  void (*write32)(unsigned, uint32_t);
};
extern "C" int64_t invoke(Registers *io, uint64_t *p, uint64_t op) {
  static virtio::net::State state;
  return virtio::net::Driver<Registers>::invoke(*io, state, p, op);
}
