#pragma once
#include "../../drivers/net/virtio-net/net.hpp"
#include <virtio/pci.hpp>

namespace grant_tests {
using namespace virtio;
static uint64_t va(const void *p) { return reinterpret_cast<uint64_t>(p); }

static void pci() {
  alignas(4) uint16_t common[28]{};
  uint16_t notify[10]{};
  uint8_t isr = 3;
  uint32_t config[2]{17, 19};
  Grant g{{Grant::magic, 1, 2, Grant::pci, 0, 8, va(common), 56, va(notify), 18,
           va(&isr), 1, va(config), 8, 0x10030, 42}};
  assert(g.valid(2) && !g.valid(1));
  common[12] = 128;
  common[15] = 2;
  PciIo<2> io(g);
  assert(io.read32(0x34) == 128 && io.read32(0x60) == 3 &&
         io.read32(0x104) == 19);
  assert(io.kick(1) && notify[8] == 1 && !notify[4] && !notify[9]);
  common[15] = 3;
  assert(!io.kick(0) && !io.read32(0x34) && notify[8] == 1);
  common[15] = 65535;
  auto variant = g;
  variant.words[5] = 1ull << 31;
  assert(!PciIo<2>(variant).kick(0));
  variant.words[5] = 0;
  assert(PciIo<2>(variant).kick(1) && notify[0] == 1);
  for (unsigned i = 0; i < 16; i++) {
    variant = g;
    constexpr uint64_t invalid[] = {0, 0, 1, 3, 1ull << 32, 3, 0,          55,
                                    0, 1, 0, 0, 0,          7, 1ull << 32, 0};
    variant.words[i] = invalid[i];
    assert(!variant.valid(2) && !PciIo<2>(variant).kick(0));
  }
  variant = g;
  variant.words[8] = va(common) + 2;
  assert(!variant.valid(2));
  variant.words[8] = UINT64_MAX - 1;
  assert(!variant.valid(2));
  variant.words[8] = va(notify) + 1;
  assert(!variant.valid(2));
  variant = g;
  variant.words[5] = 1;
  assert(!variant.valid(2));
  variant.words[5] = 1ull << 32;
  assert(!variant.valid(2));
}

static void blockEntry() {
  alignas(4096) block::Control control{};
  struct alignas(4096) QueuePage {
    block::Memory mem;
  } queue{};
  uint32_t regs[0x108 / 4]{0x74726976, 2, 2};
  regs[0x10 / 4] = 1 | block::flush;
  regs[0x34 / 4] = block::depth;
  regs[0x100 / 4] = 17;
  uint64_t p[19]{Grant::magic,
                 1,
                 2,
                 Grant::mmio,
                 0,
                 0,
                 va(regs),
                 sizeof(regs),
                 0,
                 0,
                 0,
                 0,
                 0,
                 0,
                 0,
                 42,
                 va(&queue.mem),
                 va(&control),
                 0x10000};
  control.dma = 0x100000;
  control.bytes = 256ull << 20;
  auto call = [&](uint64_t reason) {
    return int64_t(glenda_entry(reason, va(p)));
  };
  p[0] = 0;
  assert(call(2) == 4 && call(3) == -19 && !regs[0x70 / 4]);
  p[0] = Grant::magic;
  p[7]--;
  assert(call(3) == -19);
  p[7]++;
  p[8] = 1;
  assert(call(3) == -19);
  p[8] = 0;
  p[17] = p[16];
  assert(call(3) == -14);
  p[17] = va(&control);
  regs[1] = 1;
  assert(call(3) == -19 && !regs[0x70 / 4]);
  regs[1] = 2;
  assert(call(3) == 17 * 512);
  p[18] = 0;
  p[1]++;
  assert(call(7) == -116);
  p[1]--;
  p[4]++;
  assert(call(6) == -116);
  p[4]--;
  assert(call(7) == 0 && call(7) == 0);
  p[18] = 0x10000;
  assert(call(3) == -116);
  p[1]++;
  regs[0x44 / 4] = 0;
  assert(call(3) == 17 * 512);
  p[1]--;
  p[18] = 0;
  assert(call(7) == -116);
  p[1]++;
  assert(call(7) == 0);
}

struct NetRegisters {
  uint32_t status{}, bank{}, queue{}, ready[2]{};
  bool stuck{};
  uint32_t read32(unsigned offset) {
    switch (offset) {
    case 0:
      return 0x74726976;
    case 4:
      return 2;
    case 8:
      return 1;
    case 0x10:
      return bank ? 1 : net::macFeature;
    case 0x34:
      return net::depth;
    case 0x44:
      return ready[queue];
    case 0x70:
      return status;
    case 0x100:
      return 2;
    default:
      return 0;
    }
  }
  void write32(unsigned offset, uint32_t value) {
    switch (offset) {
    case 0x14:
      bank = value;
      break;
    case 0x30:
      queue = value;
      break;
    case 0x44:
      ready[queue] = value;
      break;
    case 0x70:
      if (stuck && !value)
        return;
      status = value;
      if (!value)
        ready[0] = ready[1] = 0;
    }
  }
};

static void network() {
  static net::Memory mem{};
  net::State s{};
  NetRegisters io;
  uint64_t p[80]{};
  uint32_t regs[0x10c / 4]{};
  Grant g{{Grant::magic, 1, 1, Grant::mmio, 0, 0, va(regs), sizeof(regs), 0, 0,
           0, 0, 0, 0, 0, 43}};
  auto call = [&](unsigned op) { return net::dispatch(io, s, p, g, op); };
  p[26] = va(&mem);
  p[27] = sizeof(mem) - 1;
  p[28] = 0x100000;
  assert(call(1) == -14);
  p[27]++;
  io.status = 7;
  assert(call(4) == 0 && call(4) == 0 && !s.binding.generation() && io.status == 7);
  io.status = 0;
  assert(call(1) == 2 && call(5) == 1);
  p[2] = va(p);
  p[3] = p[4] = 64;
  assert(call(3) == -14);
  p[28] += 4096;
  assert(call(5) == -116);
  p[28] -= 4096;
  io.stuck = true;
  assert(call(4) == -110 && s.life == net::State::quarantine);
  g.words[1]++;
  assert(call(1) == -116 && call(4) == -116);
  g.words[1]--;
  io.stuck = false;
  assert(!call(4) && !call(4) && call(1) == -116);
  g.words[1]++;
  assert(call(1) == 2);
  g.words[1]--;
  assert(call(4) == -116);
  g.words[1]++;
  assert(!call(4));
}
} // namespace grant_tests
