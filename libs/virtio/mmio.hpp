#pragma once
#include <stdint.h>

namespace virtio {
  // Include peripheral I/O as well as coherent memory in the ordering
  // domain. This also orders DMA buffer reuse after reset confirmation.
inline void ioBarrier() {
#if defined(__riscv)
    asm volatile("fence iorw, iorw" ::: "memory");
#elif defined(__aarch64__)
    asm volatile("dmb sy" ::: "memory");
#else

    __atomic_thread_fence(__ATOMIC_SEQ_CST);
#endif
  }


// Borrow an exclusively granted, word-aligned, little-endian device mapping.
// The caller keeps the window mapped across all transport accesses and
// supplies its actual length at start. Offsets must be aligned and in range.
class MappedIo {
  volatile uint32_t *words;

public:
  explicit MappedIo(volatile uint32_t *registers) : words(registers) {}
  uint32_t read32(unsigned offset) const {
    ioBarrier();
    auto value = words[offset / 4];
    ioBarrier();
    return value;
  }
  void write32(unsigned offset, uint32_t value) {
    ioBarrier();
    words[offset / 4] = value;
    ioBarrier();
  }
};
} // namespace virtio
