#pragma once
#include <stdint.h>

namespace virtio {
template <class IO> bool kick(IO &io, uint16_t queue) {
  if constexpr (requires { io.kick(queue); })
    return io.kick(queue);
  io.write32(0x50, queue);
  return true;
}

constexpr uint64_t version1 = 1ull << 32;
constexpr uint64_t access_platform = 1ull << 33;
constexpr uint16_t next = 1, writable = 2;
struct alignas(16) Descriptor {
  uint64_t address;
  uint32_t size;
  uint16_t flags, link;
};
struct Used {
  uint32_t head, length;
};
static_assert(sizeof(Descriptor) == 16 && sizeof(Used) == 8);

// Little-endian, coherent DMA only. The transport orders the subsequent
// doorbell write against memory and retains all mappings until quiescence.
template <uint16_t N> struct Split {
  static_assert(N && !(N & (N - 1)) && N <= 32768);
  Descriptor desc[N];
  struct {
    uint16_t flags, index, heads[N], used_event;
  } avail;
  struct alignas(4) {
    uint16_t flags, index;
    Used entries[N];
    uint16_t avail_event;
  } used;

  void publish(uint16_t cursor, uint16_t head, uint16_t size = N) {
    avail.heads[cursor % size] = head;
    __atomic_store_n(&avail.index, uint16_t(cursor + 1), __ATOMIC_RELEASE);
  }
  uint16_t pending(uint16_t cursor) const {
    return uint16_t(__atomic_load_n(&used.index, __ATOMIC_ACQUIRE) - cursor);
  }
};
} // namespace virtio
