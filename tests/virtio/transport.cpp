#include "block.hpp"
#include <cassert>
#include <virtio/mmio.hpp>

using namespace virtio;
using namespace virtio::block;

struct Registers {
  uint32_t words[0x108 / 4]{0x74726976, 2, 2};
  MappedIo io{words};
  bool stuck{}, rejectFeatures{}, rejectQueue{};
  unsigned changes{}, notifications{}, writes{};
  uint32_t selected[2]{};

  Registers() {
    io.write32(0x34, depth);
    io.write32(0x100, 17);
    io.write32(0x104, 2);
  }

  uint32_t read32(unsigned offset) {
    if (offset == 0x10)
      return io.read32(0x14) ? 3 : flush;
    if (offset == 0xfc && changes) {
      --changes;
      io.write32(offset, io.read32(offset) + 1);
    }
    return io.read32(offset);
  }
  void write32(unsigned offset, uint32_t value) {
    ++writes;
    if (offset == 0x70 && !value) {
      if (stuck)
        return;
      io.write32(0x44, 0);
    }
    if (offset == 0x70 && value == 11 && rejectFeatures)
      value = 3;
    if (offset == 0x44 && rejectQueue)
      return;
    if (offset == 0x20)
      selected[io.read32(0x24)] = value;
    if (offset == 0x50) {
      assert(!value);
      ++notifications;
    }
    io.write32(offset, value);
  }
  uint64_t address(unsigned offset) {
    return read32(offset) | (uint64_t(read32(offset + 4)) << 32);
  }
};

// Complete a FLUSH inside the periodic status read, after the empty poll
// but before the driver samples its deadline. No second notification.
static void deadline(uint8_t status, uint32_t length, bool reset,
                     int64_t want) {
  struct Io {
    Registers &regs;
    Memory &memory;
    uint8_t status;
    uint32_t length;
    bool reset;
    uint32_t read32(unsigned offset) {
      auto &used = memory.ring.used;
      if (offset == 0x70 && regs.notifications && !used.index) {
        memory.status[0] = status;
        used.entries[0] = {0, length};
        __atomic_store_n(&used.index, uint16_t(1), __ATOMIC_RELEASE);
        if (reset)
          regs.io.write32(offset, 15 | 64);
        // Hosted ticks are nanoseconds. Force expiry before this read returns.
        using Clock = std::chrono::steady_clock;
        const auto start = Clock::now();
        while (Clock::now() - start < std::chrono::nanoseconds(15)) {
        }
      }
      return regs.read32(offset);
    }
    void write32(unsigned offset, uint32_t value) {
      regs.write32(offset, value);
    }
  };
  Registers regs;
  Memory memory{};
  Control control{};
  control.dma = 0x20000;
  control.bytes = Resident<Io>::windowBytes;
  control.clockHz = 1;
  Io io{regs, memory, status, length, reset};
  assert(Resident<Io>::invoke(io, memory, control, 3, 0x10000) > 0);
  assert(Resident<Io>::invoke(io, memory, control, 6, 0) == want);
  assert(regs.notifications == 1 && memory.ring.used.index == 1);
  assert(control.state == (reset || !length ? Control::State::quarantine
                                            : Control::State::running));
}

static void resident() {
  struct Io {
    Registers &regs;
    uint32_t read32(unsigned offset) { return regs.read32(offset); }
    void write32(unsigned offset, uint32_t value) {
      regs.write32(offset, value);
    }
  };
  Memory memory{};
  Control control{};
  Registers regs;
  constexpr uint64_t base = 0x10000, dma = 0x20000;
  constexpr auto limit = Resident<Io>::windowBytes;
  auto call = [&](uint64_t reason, uint64_t arg) {
    return Resident<Io>::invoke({regs}, memory, control, reason, arg);
  };
  assert(call(4, 0) == -19);
  assert(call(3, base) == -22);
  control.bytes = limit;
  control.dma = UINT64_MAX - 4095;
  assert(call(3, base) == -22);
  control.dma = dma;
  assert(call(3, dma) == -22 && call(3, base + 1) == -22);
  assert(!regs.writes);
  regs.words[2] = 0;
  assert(call(3, base) == 0 && !regs.writes);
  regs.words[2] = 2;
  regs.rejectFeatures = true;
  assert(call(3, base) == -5 && call(3, base) == -16);
  assert(call(7, 0) == 0);
  regs.rejectFeatures = false;
  assert(call(3, base) == 0x200000011ll * 512);
  assert(call(4, 0) == -22);
  control.length = 513;
  assert(call(5, 0) == -22);
  control.length = (4 << 20) + 512;
  assert(call(4, 0) == -22);
  control.length = 1ull << 32 | 512;
  assert(call(4, 0) == -22);
  control.length = 512;
  assert(call(4, 1) == -22 && call(5, limit) == -22);
  assert(call(4, UINT64_MAX - 511) == -22);
  assert(call(6, 1) == -22 && call(7, 1) == -22);
  assert(!regs.notifications && !memory.ring.avail.index);
  // The accepted bus range stays fixed even if the host changes its inputs.
  control.dma = 0;
  assert(call(4, limit - 512) == -110);
  assert(memory.ring.desc[1].address == dma + limit - 512);
  assert(call(4, 0) == -19 && call(3, base) == -16);
  regs.stuck = true;
  assert(call(7, 0) == -110 && call(6, 0) == -19);
  regs.stuck = false;
  assert(call(7, 0) == 0 && call(7, 0) == 0);
  assert(regs.notifications == 1);

  // The timed path must also quarantine an unconfirmed request.
  control.dma = dma;
  control.clockHz = 1;
  assert(call(3, base) > 0);
  assert(call(6, 0) == -110 && call(6, 0) == -19);
  assert(regs.notifications == 2 && call(7, 0) == 0);
}

int main() {
  deadline(0, 1, false, 0);
  deadline(1, 1, false, -5);
  deadline(2, 1, false, -95);
  deadline(0, 0, false, -5);
  deadline(0, 1, true, -5);
  resident();
  constexpr uint64_t base = 0x123456780000ull;
  Registers regs;
  Device device(regs);
  uint64_t features = 7, sectors = 9;
  auto start = [&] {
    return device.start(0x108, base, true, features, sectors);
  };
  assert(!device.reset() && !device.notify() && !device.acknowledge());
  assert(device.start(0x107, base, true, features, sectors) ==
         StartResult::invalidMapping);
  assert(device.start(0x108, base + 1, true, features, sectors) ==
         StartResult::invalidMapping);
  regs.words[1] = 1;
  assert(start() == StartResult::wrongDevice && !regs.writes);
  regs.words[1] = 2;
  regs.io.write32(0x70, 1);
  regs.stuck = true;
  assert(start() == StartResult::resetTimeout);
  regs.stuck = false;
  regs.rejectFeatures = true;
  assert(start() == StartResult::featuresRejected);
  assert(regs.read32(0x70) & 128);
  regs.rejectFeatures = false;
  regs.io.write32(0x34, depth - 1);
  assert(start() == StartResult::queueUnavailable);
  regs.io.write32(0x34, depth);
  regs.rejectQueue = true;
  assert(start() == StartResult::queueRejected);
  regs.rejectQueue = false;
  regs.changes = 32;
  assert(start() == StartResult::unstableConfig);
  assert(!device.notify() && features == 7 && sectors == 9);
  regs.changes = 2;
  assert(start() == StartResult::ok && device.ready());
  assert(!regs.changes && sectors == 0x200000011ull);
  assert(features == (version1 | access_platform | flush));
  assert(regs.selected[0] == flush && regs.selected[1] == 3);
  assert(regs.read32(0x38) == depth && regs.address(0x80) == base);
  assert(regs.address(0x90) == base + offsetof(Split<depth>, avail));
  assert(regs.address(0xa0) == base + offsetof(Split<depth>, used));
  assert(start() == StartResult::busy);
  assert(device.notify() && regs.notifications == 1);
  regs.io.write32(0x60, 7);
  assert(device.acknowledge() == 3 && regs.read32(0x64) == 3);
  regs.io.write32(0x70, 15 | 64);
  assert(!device.ready() && !device.notify() && regs.notifications == 1);
  regs.stuck = true;
  assert(!device.reset() && !device.ready());
  regs.stuck = false;
  assert(device.reset() && !device.notify() && !regs.read32(0x44));
}
