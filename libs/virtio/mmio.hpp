#pragma once
#include <stdint.h>

namespace virtio {
// Borrow an exclusively granted, word-aligned, little-endian device mapping.
// The caller keeps the window mapped across all transport accesses and
// supplies its actual length at start. Offsets must be aligned and in range.
class MappedIo {
  volatile uint32_t *words;

  // Include peripheral I/O as well as coherent memory in the ordering
  // domain. This also orders DMA buffer reuse after reset confirmation.
  static void barrier() {
#if defined(__riscv)
    asm volatile("fence iorw, iorw" ::: "memory");
#elif defined(__aarch64__)
    asm volatile("dmb sy" ::: "memory");
#else
    // Host tests with ordinary memory standing in for registers.
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
#endif
  }

public:
  explicit MappedIo(volatile uint32_t *registers) : words(registers) {}
  uint32_t read32(unsigned offset) const {
    barrier();
    auto value = words[offset / 4];
    barrier();
    return value;
  }
  void write32(unsigned offset, uint32_t value) {
    barrier();
    words[offset / 4] = value;
    barrier();
  }
};
} // namespace virtio
