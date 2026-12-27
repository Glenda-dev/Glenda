#pragma once
#include <stddef.h>
#include <virtio/grant.hpp>
#include <virtio/split.hpp>

namespace virtio::net {
constexpr uint16_t depth = 128;
constexpr unsigned slotBytes = 2048;
// VERSION_1 always includes num_buffers, even without mergeable RX.
constexpr unsigned header = 12;
constexpr uint64_t mtuFeature = 1u << 3, macFeature = 1u << 5,
                   statusFeature = 1u << 16;
using Ring = Split<depth>;
struct alignas(4096) Memory {
  Ring rx, tx;
  uint8_t incoming[depth][slotBytes], outgoing[depth][slotBytes];
};
static_assert(sizeof(Memory) <= (2u << 20));

// State is private to one serialized resident module. The device only sees
// the two rings and packet buffers. Retain the entire DMA grant on failure
// until a confirmed reset. Never lend the caller's packet buffer to hardware.
struct State {
  enum Life : uint8_t { idle, quarantine, running } life;
  uint64_t va, bus, features, mac;
  uint16_t mtu, rxDone, rxPosted, txDone, txPosted;
  bool up, live[depth];
  Grant binding;
  uint64_t bytes;
};

template <class IO> class Driver {
  IO &io;
  State &s;
  Memory &dma;
  uint64_t *page;
  enum Error : int64_t {
    failed = -5,
    again = -11,
    fault = -14,
    busy = -16,
    absent = -19,
    invalid = -22,
    oversize = -90,
    unsupported = -95,
    down = -100,
    timeout = -110
  };

  void pair(unsigned reg, uint64_t value) {
    io.write32(reg, uint32_t(value));
    io.write32(reg + 4, uint32_t(value >> 32));
  }
  bool advance(uint32_t status) {
    io.write32(0x70, status);
    return io.read32(0x70) == status;
  }
  int64_t fail(int64_t error) {
    s.life = State::quarantine;
    io.write32(0x70, io.read32(0x70) | 128);
    return error;
  }
  int64_t reset() {
    s.life = State::quarantine;
    io.write32(0x70, 0);
    for (unsigned j = 0; j < 1024; j++)
      if (!io.read32(0x70)) {
        s.life = State::idle;
        return 0;
      }
    return timeout;
  }
  bool setup(unsigned index, Ring &ring, uint64_t base) {
    io.write32(0x30, index);
    if (io.read32(0x44) || io.read32(0x34) < depth)
      return false;
    auto *bytes = reinterpret_cast<volatile uint8_t *>(&ring);
    for (size_t j = 0; j < sizeof(ring); j++)
      bytes[j] = 0;
    // VIRTQ_AVAIL_F_NO_INTERRUPT. Polling still acknowledges config changes.
    ring.avail.flags = 1;
    io.write32(0x38, depth);
    pair(0x80, base + offsetof(Ring, desc));
    pair(0x90, base + offsetof(Ring, avail));
    pair(0xa0, base + offsetof(Ring, used));
    io.write32(0x44, 1);
    return io.read32(0x44) == 1;
  }
  bool config() {
    for (unsigned j = 0; j < 16; j++) {
      const auto generation = io.read32(0xfc);
      const auto low = io.read32(0x100);
      const auto high = io.read32(0x104);
      const uint16_t mtu =
          (s.features & mtuFeature) ? io.read32(0x108) >> 16 : 1500;
      if (generation != io.read32(0xfc))
        continue;
      const uint64_t mac = low | (uint64_t(high & 0xffff) << 32);
      if (!mac || (mac & 1) || mtu < 68 || mtu > slotBytes - header - 18)
        return false;
      s.up = !(s.features & statusFeature) || (high & 0x10000);
      page[8] = s.mtu = mtu;
      page[9] = s.mac = mac;
      page[10] = s.up;
      return true;
    }
    return false;
  }
  int64_t start() {
    if (s.life != State::idle)
      return busy;
    s.va = page[26];
    s.bus = page[28];
    if (reset() != 0)
      return timeout;
    s.life = State::quarantine;
    if (!advance(1) || !advance(3))
      return fail(failed);
    io.write32(0x14, 0);
    uint64_t features = io.read32(0x10);
    io.write32(0x14, 1);
    features |= uint64_t(io.read32(0x10)) << 32;
    constexpr uint64_t required = version1 | macFeature;
    if ((features & required) != required)
      return fail(unsupported);
    s.features = features & (required | statusFeature | mtuFeature);
    for (unsigned j = 0; j < 2; j++) {
      io.write32(0x24, j);
      io.write32(0x20, uint32_t(s.features >> (32 * j)));
    }
    if (!advance(11))
      return fail(unsupported);
    if (!config() || !setup(0, dma.rx, s.bus + offsetof(Memory, rx)) ||
        !setup(1, dma.tx, s.bus + offsetof(Memory, tx)))
      return fail(failed);
    s.rxDone = s.rxPosted = s.txDone = s.txPosted = 0;
    for (uint16_t j = 0; j < depth; j++) {
      s.live[j] = false;
      dma.rx.desc[j] = {s.bus + offsetof(Memory, incoming) + j * slotBytes,
                        slotBytes, writable, 0};
      dma.rx.publish(s.rxPosted++, j);
    }
    if (!advance(15))
      return fail(failed);
    s.life = State::running;
    if (!kick(io, 0))
      return fail(failed);
    return int64_t(s.mac);
  }

  bool reclaim() {
    auto count = dma.tx.pending(s.txDone);
    if (count > uint16_t(s.txPosted - s.txDone))
      return false;
    while (count--) {
      const auto entry = dma.tx.used.entries[s.txDone++ % depth];
      if (entry.head >= depth || !s.live[entry.head] || entry.length != 0)
        return false;
      s.live[entry.head] = false;
    }
    return true;
  }
  int64_t send(const uint8_t *buf, uint64_t n) {
    if (n < 14 || n > unsigned(s.mtu) + 18)
      return oversize;
    uint16_t id = 0;
    while (id < depth && s.live[id])
      id++;
    if (id == depth)
      return again;
    auto *dst = dma.outgoing[id];
    for (unsigned j = 0; j < header; j++)
      dst[j] = 0;
    for (unsigned j = 0; j < n; j++)
      dst[header + j] = buf[j];
    dma.tx.desc[id] = {s.bus + offsetof(Memory, outgoing) + id * slotBytes,
                       uint32_t(header + n), 0, 0};
    s.live[id] = true;
    dma.tx.publish(s.txPosted++, id);
    if (!kick(io, 1))
      return fail(failed);
    return int64_t(n);
  }
  int64_t receive(uint8_t *buf, uint64_t capacity) {
    const auto count = dma.rx.pending(s.rxDone);
    if (!count)
      return again;
    if (count > depth)
      return fail(failed);
    const auto entry = dma.rx.used.entries[s.rxDone % depth];
    if (entry.head >= depth || entry.length > slotBytes ||
        entry.length < header)
      return fail(failed);
    const auto *src = dma.incoming[entry.head];
    const auto n = entry.length - header;
    int64_t result = oversize;
    // No checksum or segmentation offload is negotiated.
    if (n >= 14 && n <= unsigned(s.mtu) + 18 && n <= capacity && !src[0] &&
        !src[1]) {
      for (unsigned j = 0; j < n; j++)
        buf[j] = src[header + j];
      result = n;
    }
    s.rxDone++;
    dma.rx.publish(s.rxPosted++, uint16_t(entry.head));
    if (!kick(io, 0))
      return fail(failed);
    return result;
  }

  int64_t run(uint64_t op) {
    if (s.life != State::idle && (s.va != page[26] || s.bus != page[28]))
      return fault;
    if (op == 1 || op == 4) {
      if (io.read32(0) != 0x74726976 || io.read32(4) != 2 || io.read32(8) != 1)
        return absent;
      return op == 1 ? start() : reset();
    }
    if (s.life != State::running)
      return absent;
    if (io.read32(0x70) != 15 || !reclaim())
      return fail(failed);
    const auto irq = io.read32(0x60) & 3;
    if (irq)
      io.write32(0x64, irq);
    if ((irq & 2 || op == 5) && !config())
      return fail(failed);
    if (op == 5)
      return s.up ? 1 : 0;
    if (!s.up)
      return down;
    if (op != 2 && op != 3)
      return invalid;
    const uint64_t n = page[4];
    if (!page[2] || n > page[3] || n > UINT64_MAX - page[2])
      return fault;
    auto *buf = reinterpret_cast<uint8_t *>(page[2]);
    return op == 2 ? receive(buf, n) : send(buf, n);
  }

public:
  static int64_t invoke(IO &registers, State &state, uint64_t *p, uint64_t op) {
    if (!p[26] || !p[28] || ((p[26] | p[28]) & 4095) ||
        p[27] < sizeof(Memory) || p[26] > UINT64_MAX - p[27] ||
        p[28] > UINT64_MAX - p[27])
      return fault;
    Driver driver(registers, state, *reinterpret_cast<Memory *>(p[26]), p);
    return driver.run(op);
  }

private:
  Driver(IO &registers, State &state, Memory &mem, uint64_t *p)
      : io(registers), s(state), dma(mem), page(p) {}
};

template <class IO>
int64_t dispatch(IO &io, State &s, uint64_t *p, const Grant &g, uint64_t op) {
  const Region scratch{reinterpret_cast<uint64_t>(p), 80 * sizeof(uint64_t)};
  const Region dma{p[26], p[27]};
  if (!g.valid(1))
    return -19;
  if (!dma.valid(sizeof(Memory), 4096) || !g.separate(dma) ||
      !g.separate(scratch) || dma.overlaps(scratch) ||
      !Region{p[28], p[27]}.valid(sizeof(Memory), 4096))
    return -14;
  if (op == 2 || op == 3) {
    const Region packet{p[2], p[3]};
    if (!packet.valid(p[4], 1) || packet.overlaps(dma) ||
        packet.overlaps(scratch) || !g.separate(packet))
      return -14;
  }
  // A CPU-only session may never open a socket. There is no live DMA
  // lease to retire on that path. Do not touch an unclaimed device.
  if (op == 4 && s.life == State::idle && !s.binding.generation())
    return 0;
  if (s.life != State::idle || op != 1) {
    if (!s.binding.same(g) || p[26] != s.va || p[27] != s.bytes ||
        p[28] != s.bus)
      return -116;
    if (op == 4 && s.life == State::idle)
      return 0;
  } else {
    if (s.binding.words[15] == g.words[15] &&
        g.generation() <= s.binding.generation())
      return -116;
  }
  auto result = Driver<IO>::invoke(io, s, p, op);
  if (op == 1 && s.life != State::idle) {
    s.binding.copy(g.words);
    s.bytes = p[27];
  }
  return result;
}
} // namespace virtio::net
