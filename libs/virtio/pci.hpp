#pragma once
#include <stdint.h>

namespace virtio {
class PciBar {
  volatile uint8_t *bar;

public:
  explicit PciBar(volatile uint32_t *registers)
      : bar(reinterpret_cast<volatile uint8_t *>(registers)) {}
  template <class T> T load(unsigned offset) const {
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
    auto value = *reinterpret_cast<volatile T *>(bar + offset);
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
    return value;
  }
  template <class T> void store(unsigned offset, T value) {
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
    *reinterpret_cast<volatile T *>(bar + offset) = value;
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
  }
};

// The loader checks the modern-only PCI device ID, all four capability
// ranges in BAR4 and notify_off_multiplier=4. Translate the split-ring
// drivers' register interface to PCI's actual field widths and offsets.
template <uint16_t Device, class Bar = PciBar> class PciIo {
  static_assert(Device == 1 || Device == 2);
  Bar bar;
  template <class T> T load(unsigned offset) const {
    return bar.template load<T>(offset);
  }
  template <class T> void store(unsigned offset, T value) {
    bar.template store<T>(offset, value);
  }

public:
  explicit PciIo(volatile uint32_t *registers) : bar(registers) {}
  explicit PciIo(Bar registers) : bar(registers) {}
  uint32_t read32(unsigned offset) const {
    switch (offset) {
    case 0:
      return 0x74726976;
    case 4:
      return 2;
    case 8:
      return Device;
    case 0x10:
      return load<uint32_t>(4);
    case 0x34:
      // Check the selected queue's doorbell fits in the granted page
      // before enabling DMA. Drivers have exclusive transport ownership.
      return load<uint16_t>(30) < 1024 ? load<uint16_t>(24) : 0;
    case 0x44:
      return load<uint16_t>(28);
    case 0x60:
      return load<uint8_t>(0x1000); // PCI ISR clears on read.
    case 0x70:
      return load<uint8_t>(20);
    case 0xfc:
      return load<uint8_t>(21);
    case 0x100:
    case 0x104:
    case 0x108:
      return load<uint32_t>(0x2000 + offset - 0x100);
    default:
      return 0;
    }
  }
  void write32(unsigned offset, uint32_t value) {
    switch (offset) {
    case 0x14:
      return store(0, value);
    case 0x24:
      return store(8, value);
    case 0x20:
      return store(12, value);
    case 0x30:
      return store(22, uint16_t(value));
    case 0x38:
      return store(24, uint16_t(value));
    case 0x44:
      return store(28, uint16_t(value));
    case 0x50: {
      // Net alternates RX and TX. Select the actual queue before
      // consulting queue_notify_off, which need not equal its index.
      store(22, uint16_t(value));
      const auto index = load<uint16_t>(30);
      if (index < 1024)
        store(0x3000 + index * 4, uint16_t(value));
      return;
    }
    case 0x64:
      return;
    case 0x70:
      return store(20, uint8_t(value));
    case 0x80:
    case 0x84:
      return store(32 + offset - 0x80, value);
    case 0x90:
    case 0x94:
      return store(40 + offset - 0x90, value);
    case 0xa0:
    case 0xa4:
      return store(48 + offset - 0xa0, value);
    }
  }
};
} // namespace virtio
