#pragma once
#include <virtio/grant.hpp>
#include <virtio/mmio.hpp>

namespace virtio {
class PciBar {
  volatile uint8_t *bar;

public:
  explicit PciBar(uint64_t address)
      : bar(reinterpret_cast<volatile uint8_t *>(address)) {}
  template <class T> T load(uint64_t offset) const {
    ioBarrier();
    auto value = *reinterpret_cast<volatile T *>(bar + offset);
    ioBarrier();
    return value;
  }
  template <class T> void store(uint64_t offset, T value) {
    ioBarrier();
    *reinterpret_cast<volatile T *>(bar + offset) = value;
    ioBarrier();
  }
};

// The provider verifies the modern PCI ID and capability chain. Keep
// independent virtual addresses, including the offsets inside their BARs.
template <uint16_t Device, class Bar = PciBar> class PciIo {
  static_assert(Device == 1 || Device == 2);
  Bar common, notify, isr, config;
  uint64_t multiplier, span;
  bool valid;
  bool doorbell(uint64_t &offset) const {
    // Both factors have been bounded (u16 queue_notify_off and u32
    // multiplier). Do not truncate the product before checking its range.
    offset = common.template load<uint16_t>(30) * multiplier;
    return span >= 2 && offset <= span - 2;
  }

public:
  explicit PciIo(const Grant &g)
      : common(g.region(0).va), notify(g.region(1).va), isr(g.region(2).va),
        config(g.region(3).va), multiplier(g.multiplier()),
        span(g.region(1).bytes), valid(g.valid(Device)) {}
  uint32_t read32(unsigned offset) const {
    if (!valid)
      return 0;
    switch (offset) {
    case 0:
      return 0x74726976;
    case 4:
      return 2;
    case 8:
      return Device;
    case 0x10:
      return common.template load<uint32_t>(4);
    case 0x34: {
      uint64_t index;
      return doorbell(index) ? common.template load<uint16_t>(24) : 0;
    }
    case 0x44:
      return common.template load<uint16_t>(28);
    case 0x60:
      return isr.template load<uint8_t>(0);
    case 0x70:
      return common.template load<uint8_t>(20);
    case 0xfc:
      return common.template load<uint8_t>(21);
    case 0x100:
    case 0x104:
    case 0x108:
      if (Device == 2 && offset == 0x108)
        return 0;
      return config.template load<uint32_t>(offset - 0x100);
    default:
      return 0;
    }
  }
  bool kick(uint16_t queue) {
    if (!valid)
      return false;
    common.template store<uint16_t>(22, queue);
    uint64_t offset;
    if (!doorbell(offset))
      return false;
    notify.template store<uint16_t>(offset, queue);
    return true;
  }
  void write32(unsigned offset, uint32_t value) {
    if (!valid)
      return;
    switch (offset) {
    case 0x14:
      return common.template store<uint32_t>(0, value);
    case 0x24:
      return common.template store<uint32_t>(8, value);
    case 0x20:
      return common.template store<uint32_t>(12, value);
    case 0x30:
      return common.template store<uint16_t>(22, uint16_t(value));
    case 0x38:
      return common.template store<uint16_t>(24, uint16_t(value));
    case 0x44:
      return common.template store<uint16_t>(28, uint16_t(value));
    case 0x50:
      if (value <= UINT16_MAX)
        kick(uint16_t(value));
      return;
    case 0x64:
      return; // ISR clears on read.
    case 0x70:
      return common.template store<uint8_t>(20, uint8_t(value));
    case 0x80:
    case 0x84:
    case 0x90:
    case 0x94:
    case 0xa0:
    case 0xa4:
      return common.template store<uint32_t>(
          32 + ((offset - 0x80) / 16) * 8 + offset % 8, value);
    }
  }
};
} // namespace virtio
