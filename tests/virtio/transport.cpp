#include "block.hpp"
#include <cassert>
#include "grant.hpp"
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

// Two empty batches at the RV64 timebase. The first is one tick short
// of expiry, the second reaches it. Exercise unsigned counter wrap too.
static void timedFlush(uint64_t start, bool gap) {
  struct Io {
    Registers &regs;
    uint64_t start;
    unsigned &reads;
    bool gap;
    uint64_t testTicks() {
      assert(reads < (gap ? 2u : 3u));
      if (!reads++)
        return start;
      return start + (gap ? 180000000 : reads == 2 ? 149999999 : 150000000);
    }
    uint32_t read32(unsigned offset) { return regs.read32(offset); }
    void write32(unsigned offset, uint32_t value) {
      regs.write32(offset, value);
    }
  };
  unsigned reads = 0;
  Registers regs;
  Memory memory{};
  Control control{};
  control.dma = 0x20000;
  control.bytes = Resident<Io>::windowBytes;
  control.clockHz = 10000000;
  Io io{regs, start, reads, gap};
  auto run = [&](uint64_t op, uint64_t arg = 0) {
    return Resident<Io>::invoke(io, memory, control, op, arg);
  };
  assert(run(3, 0x10000) > 0);
  assert(run(6) == -110);
  assert(control.state == Control::State::quarantine);
  assert(control.timeoutTicks == (gap ? 180000000 : 150000000));
  assert(control.maxSampleGap == (gap ? 180000000 : 149999999));
  assert(control.samples == (gap ? 1 : 2));
  // Late completion cannot release the loan or start another transfer.
  memory.status[0] = 0;
  memory.ring.used.entries[0] = {0, 1};
  __atomic_store_n(&memory.ring.used.index, uint16_t(1), __ATOMIC_RELEASE);
  assert(run(6) == -19 && run(5) == -19 && run(3, 0x10000) == -16);
  assert(regs.notifications == 1 && memory.ring.avail.index == 1);
  assert(run(7) == 0 && control.state == Control::State::idle);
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
  control.bytes = 9ull << 30;
  assert(call(3, base) == -22);
  for (uint64_t size = 512ull << 20; size <= (8ull << 30); size += limit) {
    regs.words[0x100 / 4] = size / 512;
    regs.words[0x104 / 4] = 0;
    control.bytes = size - 512;
    assert(call(3, base) == -22);
    control.bytes = size;
    assert(call(3, base) == int64_t(size));
    assert(call(4, size) == -22);
    assert(call(4, size - 512) == -110);
    assert(memory.ring.desc[1].address == dma + size - 512);
    assert(call(7, 0) == 0);
  }
}

// Complete each preload in reverse order, with one real doorbell driving
// the full set. Invalid completions retain DMA ownership until reset.
static void preload() {
  struct Io {
    Registers &regs;
    Memory &memory;
    enum Mode { reverse, fail, duplicate, stall, reject } mode;
    uint32_t read32(unsigned offset) { return regs.read32(offset); }
    void write32(unsigned offset, uint32_t value) { regs.write32(offset, value); }
    uint64_t testTicks() { return regs.notifications ? ++regs.changes * 16 : 0; }
    bool kick(uint16_t q) {
      static constexpr unsigned bytes = 4u << 20;
      const auto chosen = regs.read32(0x38);
      const unsigned n = chosen / 4;
      assert(q == 0);
      ++regs.notifications;
      if (mode == reject)
        return false;
      auto &ring = memory.ring;
      const auto cur = ring.used.index;
      assert(uint16_t(ring.avail.index - cur) == n);
      for (unsigned j = 0; j < n; ++j) {
        const unsigned i = mode == duplicate ? 0 : n - 1 - j;
        const auto head = ring.avail.heads[(cur + i) % chosen];
        assert(head == 3 * i && memory.headers[i].type == Op::read);
        assert(memory.headers[i].sector == uint64_t(i) * bytes / 512);
        assert(ring.desc[head + 1].address == 0x20000 + i * bytes);
        assert(ring.desc[head + 1].size == bytes);
        memory.status[i] = (mode == fail && i == 5) ? 1 : 0;
        ring.used.entries[(cur + j) % chosen] = {head, bytes + 1};
        if (mode == stall)
          break;
      }
      __atomic_store_n(&ring.used.index, uint16_t(cur + (mode == stall ? 1 : n)),
                       __ATOMIC_RELEASE);
      return true;
    }
  };
  using Driver = Resident<Io>;
  for (auto mode : {Io::reverse, Io::fail, Io::duplicate, Io::stall, Io::reject}) {
    Registers regs;
    Memory memory{};
    Control control{};
    control.bytes = Driver::windowBytes;
    control.dma = 0x20000;
    control.clockHz = 1;
    auto call = [&](uint64_t op, uint64_t arg) {
      return Driver::invoke({regs, memory, mode}, memory, control, op, arg);
    };
    assert(call(3, 0x10000) > 0);
    for (auto bad : {0, 3, 5, 9, 15}) {
      control.length = Driver::preloadTag | bad;
      assert(call(4, 0) == -22);
    }
    control.length = Driver::preloadTag | Driver::preloadCount;
    assert(call(5, 0) == -22 && call(4, control.bytes - 512) == -22);
    assert(memory.ring.avail.index == 0 && regs.notifications == 0);
    const auto result = call(4, 0);
    assert(regs.notifications == 1 && memory.ring.avail.index == 8);
    if (mode == Io::reverse || mode == Io::fail) {
      assert(control.state == Control::State::running);
      assert(result == (mode == Io::reverse ? 32 << 20 : -5));
      // A reported I/O error must still return all eight slots.
      for (unsigned n = 0; n < 5; ++n)
        assert(call(4, 0) == result);
      assert(regs.notifications == 6 && memory.ring.used.index == 48);
    } else {
      assert(result == (mode == Io::stall ? -110 : -5));
      assert(control.state == Control::State::quarantine);
      assert(call(4, 0) == -19 && regs.notifications == 1);
      regs.stuck = true;
      assert(call(7, 0) == -110 && call(4, 0) == -19);
      regs.stuck = false;
    }
    assert(call(7, 0) == 0);
    if (mode == Io::reverse) {
      // Respect the device maximum for both producer and consumer wraps.
      for (auto offered : {2u, 4u, 7u, 8u, 16u, 31u}) {
        regs.io.write32(0x34, offered);
        if (offered < 4) {
          assert(call(3, 0x10000) == -5 && call(7, 0) == 0);
          continue;
        }
        const unsigned size = offered < 8 ? 4 : offered < 16 ? 8 : 16;
        assert(call(3, 0x10000) > 0 && regs.read32(0x38) == size);
        for (unsigned j = 0; j < 12; ++j) {
          assert(call(4, 0) == (size << 20));
          assert(control.timeoutTicks == size / 4 &&
                 control.maxSampleGap == size / 4 && control.samples == 1);
        }
        assert(call(7, 0) == 0);
      }
      regs.io.write32(0x34, depth);
    }
    // No prefix may be published on a smaller disk.
    regs.io.write32(0x100, (32 << 20) / 512 - 1);
    regs.io.write32(0x104, 0);
    assert(call(3, 0x10000) > 0);
    assert(call(4, 0) == -22 && memory.ring.avail.index == 0);
    assert(call(7, 0) == 0);
  }
}

// Driver returns to its exclusive owner between submission and polling.
// Re-entrance, a wrong continuation and a stale attachment cannot consume
// the outstanding records. No ack is sent by the interrupt-mode driver.
static void asynchronous() {
  struct Io {
    Registers &regs;
    uint32_t read32(unsigned offset) { return regs.read32(offset); }
    void write32(unsigned offset, uint32_t value) { regs.write32(offset, value); }
  };
  using Driver = Resident<Io>;
  Memory mem{};
  Control ctrl{};
  Registers regs;
  ctrl.bytes = Driver::windowBytes;
  ctrl.dma = 0x20000;
  auto run = [&](uint64_t op, uint64_t arg) {
    return Driver::invoke({regs}, mem, ctrl, op, arg);
  };
  assert(run(3, 0x10000) > 0);
  ctrl.length = Driver::irqTag | 2;
  assert(run(4, 0) == -115 && run(4, 0) == -16);
  assert(run(5, 0) == -16 && run(6, 0) == -16);
  assert(regs.notifications == 1);
  ctrl.length = Driver::collectTag | 4;
  assert(run(4, 0) == -22);
  ctrl.length = Driver::collectTag | 2;
  assert(run(4, 512) == -22 && run(4, 0) == -115);
  auto complete = [&](unsigned index, unsigned slot) {
    mem.status[slot] = 0;
    mem.ring.used.entries[index] = {3 * slot, (4u << 20) + 1};
    __atomic_store_n(&mem.ring.used.index, uint16_t(index + 1), __ATOMIC_RELEASE);
  };
  regs.io.write32(0x60, 1);
  complete(0, 1);
  assert(run(4, 0) == -115 && regs.notifications == 1);
  complete(1, 0);
  assert(run(4, 0) == (8 << 20) && run(4, 0) == -22);
  assert(ctrl.state == Control::State::running && !regs.io.read32(0x64));
  ctrl.length = Driver::irqTag | 2;
  assert(run(4, 0) == -115);
  complete(2, 1);
  complete(3, 1);
  ctrl.length = Driver::collectTag | 2;
  assert(run(4, 0) == -5 && ctrl.state == Control::State::quarantine);
  assert(run(4, 0) == -19 && run(7, 0) == 0);
  assert(run(3, 0x10000) > 0 && run(4, 0) == -22);
  ctrl.length = Driver::irqTag | 1;
  assert(run(4, 0) == -115);
  regs.stuck = true;
  assert(run(7, 0) == -110 && run(4, 0) == -19);
  regs.stuck = false;
  assert(run(7, 0) == 0 && regs.notifications == 3);
}

// Runtime IRQ transfers must match the attachment, operation, byte range
// and submission ticket before inspecting any used descriptor.
static void runtimeIo() {
  struct Io {
    Registers &regs;
    uint32_t features;
    uint32_t read32(unsigned offset) {
      if (offset == 0x10 && !regs.io.read32(0x14))
        return features;
      return regs.read32(offset);
    }
    void write32(unsigned offset, uint32_t value) {
      regs.write32(offset, value);
    }
  };
  using Driver = Resident<Io>;
  Memory mem{};
  Control ctrl{};
  Registers regs;
  ctrl.bytes = Driver::windowBytes;
  ctrl.dma = 0x20000;
  Grant grant{{Grant::magic, 1, 2, Grant::mmio, 0, 0,
               grant_tests::va(regs.words), sizeof(regs.words), 0, 0, 0, 0, 0,
               0, 0, 42}};
  uint32_t features = flush;
  auto run = [&](uint64_t op, uint64_t arg, uint64_t length) {
    ctrl.length = length;
    return dispatch(Io{regs, features}, grant, mem, ctrl, op, arg);
  };
  constexpr uint64_t submit = Driver::submitIo, collect = Driver::collectIo;
  constexpr uint64_t first = 1ull << 16;
  assert(run(3, 0x10000, 0) > 0);
  assert(run(4, 1, submit | 1) == -22);
  assert(run(4, 1, submit | first) == -22);
  assert(run(4, 513, submit | first | 8193) == -22);
  assert(run(5, 3, submit | first | 1) == -22);
  assert(run(5, ctrl.bytes + 1, submit | first | 1) == -22);
  assert(run(6, 0, submit | first) == -22);
  assert(run(6, 513, submit | first) == -22);
  assert(run(6, 1, submit | first | 1) == -22);
  assert(run(6, 1, collect | first) == -22 && !regs.notifications);

  // Cycle through several wraps of the ring, always exactly one operation
  // in flight. The barrier cannot pass a write or be reported twice.
  for (unsigned j = 0; j < 3 * depth; j++) {
    const uint64_t op = 4 + j % 3;
    const uint64_t arg = op == 6 ? 1 : 513;
    const uint32_t sectors = op == 6 ? 0 : 8;
    const uint64_t key = (j + 1) * first | sectors;
    assert(run(op, arg, submit | key) == -115);
    assert(run(6, 1, submit | (j + 2) * first) == -16);
    assert(run(4, 0, 512) == -16);
    assert(run(op, arg, collect | key) == -115);
    assert(mem.headers[0].sector == arg / 512);
    assert(mem.headers[0].type == (op == 4   ? Op::read
                                   : op == 5 ? Op::write
                                             : Op::flush_disk));
    if (op != 6)
      assert(mem.ring.desc[1].address == ctrl.dma + 512);
    const uint8_t status = j == 5 ? 1 : j == 6 ? 2 : 0;
    mem.status[0] = status;
    mem.ring.used.entries[j % depth] = {0, op == 4 ? sectors * 512 + 1 : 1};
    __atomic_store_n(&mem.ring.used.index, uint16_t(j + 1), __ATOMIC_RELEASE);
    ++grant.words[1];
    assert(run(op, arg, collect | key) == -116);
    --grant.words[1];
    assert(run(op, arg + 512, collect | key) == -22);
    assert(run(op == 5 ? 4 : 5, arg, collect | key) == -22);
    assert(run(op, arg, collect | (key ^ 1)) == -22);
    assert(run(op, arg, collect | (key - first)) == -22);
    const int64_t expected = status == 1   ? -5
                             : status == 2 ? -95
                                           : int64_t(sectors) * 512;
    assert(run(op, arg, collect | key) == expected);
    assert(run(op, arg, collect | key) == -22);
    assert(run(op, arg, submit | key) == -22);
    assert(ctrl.state == Control::State::running &&
           regs.notifications == j + 1);
  }
  assert(run(6, 1, submit | 0xffffffff0000ull) == -115);
  mem.status[0] = 0;
  mem.ring.used.entries[0] = {0, 2};
  __atomic_store_n(&mem.ring.used.index, uint16_t(3 * depth + 1),
                   __ATOMIC_RELEASE);
  assert(run(6, 1, collect | 0xffffffff0000ull) == -5);
  assert(ctrl.state == Control::State::quarantine);
  regs.stuck = true;
  assert(run(7, 0, 0) == -110 && run(6, 1, submit | first) == -19);
  regs.stuck = false;
  assert(run(7, 0, 0) == 0 && run(3, 0x10000, 0) == -116);
  ++grant.words[1];
  features = read_only;
  assert(run(3, 0x10000, 0) > 0);
  assert(run(5, 1, submit | first | 1) == -95);
  assert(run(6, 1, submit | first) == -95);
  assert(run(4, 1, submit | first | 1) == -115);
  assert(run(7, 0, 0) == 0);
}

int main() {
  runtimeIo();
  asynchronous();
  preload();
  grant_tests::pci();
  grant_tests::blockEntry();
  grant_tests::network();
  timedFlush(0, false);
  timedFlush(UINT64_MAX - 100, false);
  timedFlush(123, true);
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
