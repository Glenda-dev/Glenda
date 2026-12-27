#include "block.hpp"
#include <stddef.h>
#include <virtio/mmio.hpp>
#include <virtio/pci.hpp>

namespace virtio::block {
static uint64_t negotiate(uint64_t offered) {
  constexpr auto supported = version1 | access_platform | read_only | flush;
  return offered & version1 ? offered & supported : 0;
}

Queue::Queue(Memory &memory, uint64_t iova, uint64_t sectors, uint64_t accepted,
             uint64_t epoch, bool translated, uint16_t size)
    : mem(memory), base(iova), capacity(sectors), features(accepted),
      generation(epoch), ringSize(size) {
  faulted = size < 4 || size > depth || (size & (size - 1)) ||
            !epoch || !accepted || negotiate(accepted) != accepted ||
            (translated && !(accepted & access_platform)) ||
            base % alignof(Memory) || base > UINT64_MAX - sizeof(Memory);
}

Result Queue::submit(uint64_t epoch, const Request &r) {
  if (epoch != generation)
    return Result::stale;
  if (faulted)
    return Result::fault;
  const bool data = r.op != Op::flush_disk;
  if (data) {
    if (r.op != Op::read && r.op != Op::write)
      return Result::invalid;
    if (r.op == Op::write && (features & read_only))
      return Result::unsupported;
    if (!r.bytes || (r.offset | r.bytes) % 512 ||
        r.offset > UINT64_MAX - r.bytes || r.iova > UINT64_MAX - r.bytes ||
        (r.iova < base + sizeof(Memory) && r.iova + r.bytes > base) ||
        (r.offset + r.bytes) / 512 > capacity)
      return Result::invalid;
  } else {
    if (!(features & flush))
      return Result::unsupported;
    if (r.offset || r.bytes || r.iova)
      return Result::invalid;
  }
  uint16_t i = 0;
  while (i < ringSize / 3 && records[i].live)
    ++i;
  if (i == ringSize / 3)
    return Result::busy;

  const uint16_t head = 3 * i;
  mem.headers[i] = {r.op, 0, r.offset / 512};
  mem.status[i] = 0xff;
  auto *d = mem.ring.desc + head;
  d[0] = {base + offsetof(Memory, headers) + i * sizeof(Header), sizeof(Header),
          next, uint16_t(head + (data ? 1 : 2))};
  if (data) {
    d[1] = {r.iova, r.bytes, uint16_t(next | (r.op == Op::read ? writable : 0)),
            uint16_t(head + 2)};
  }
  d[2] = {base + offsetof(Memory, status) + i, 1, writable, 0};
  records[i] = {true, r.op == Op::read ? r.bytes + 1 : 1, r.cookie};
  ++active;
  mem.ring.publish(submitted++, head, ringSize);
  return Result::ok;
}

Result Queue::poll(uint64_t epoch, uint64_t &cookie) {
  if (epoch != generation)
    return Result::stale;
  if (faulted)
    return Result::fault;
  const auto count = mem.ring.pending(consumed);
  if (!count)
    return Result::empty;
  // Impossible returns quarantine all outstanding loans until device reset.
  faulted = true;
  if (count > active)
    return Result::fault;
  const auto entry = mem.ring.used.entries[consumed % ringSize];
  if (entry.head >= (ringSize / 3) * 3 || entry.head % 3)
    return Result::fault;
  const auto i = entry.head / 3;
  auto &record = records[i];
  if (!record.live || !entry.length || entry.length > record.expected)
    return Result::fault;
  const auto status = mem.status[i];
  if (status > 2 || (!status && entry.length != record.expected))
    return Result::fault;
  faulted = false;
  cookie = record.cookie;
  record.live = false;
  --active;
  ++consumed;
  return status == 0   ? Result::ok
         : status == 1 ? Result::io_error
                       : Result::unsupported;
}

// Reason 2 is an authorized read-and-reset self-test, not discovery.
enum Probe : uint64_t {
  absent,
  success,
  badDma,
  badMagic,
  wrongDevice,
  resetFailed,
  submitFailed,
  notifyFailed,
  timeout,
  badCompletion,
  ioError,
  unsupported,
  wrongCookie,
  lostReady,
  startError = 16
};

static constexpr uint32_t page = 4096;
static_assert(sizeof(Memory) <= page);

template <class BlockIo>
static Probe readPage(Device<BlockIo> &device, Queue &queue, uint64_t buffer) {
  constexpr uint64_t expected = 1;
  if (queue.submit(1, {Op::read, 0, buffer, page, expected}) != Result::ok)
    return submitFailed;
  if (!device.notify())
    return notifyFailed;
  uint64_t cookie = 0;
  for (unsigned n = 0; n < 10000000; ++n) {
    switch (queue.poll(1, cookie)) {
    case Result::empty:
      continue;
    case Result::io_error:
      return ioError;
    case Result::unsupported:
      return unsupported;
    case Result::ok:
      if (cookie != expected)
        return wrongCookie;
      return device.ready() ? success : lostReady;
    default:
      return badCompletion;
    }
  }
  return timeout;
}

template <class BlockIo>
static uint64_t probe(BlockIo io, Memory &memory, uint64_t base) {
  if (!base || base % page || base > UINT64_MAX - 2 * page)
    return badDma;
  if (io.read32(0) != 0x74726976)
    return badMagic;
  if (!io.read32(8))
    return absent;

  Device<BlockIo> device(io);
  uint64_t features{}, sectors{};
  const auto start = device.start(0x108, base, false, features, sectors);
  if (start == StartResult::wrongDevice)
    return wrongDevice;
  if (start == StartResult::invalidMapping)
    return badDma;
  if (start == StartResult::resetTimeout)
    return resetFailed;
  if (start != StartResult::ok) {
    if (!device.reset())
      return resetFailed;
    return startError + static_cast<uint64_t>(start);
  }

  Queue queue(memory, base, sectors, features, 1, false);
  const auto result = readPage(device, queue, base + page);
  device.acknowledge();
  return device.reset() ? result : resetFailed;
}

static uint64_t invoke(uint64_t reason, uint64_t arg) {
  Region params{arg, 19 * sizeof(uint64_t)};
  if (!params.valid(params.bytes, alignof(uint64_t)))
    return reason == 2 ? uint64_t(badDma) : uint64_t(-14);
  const auto *p = reinterpret_cast<const uint64_t *>(arg);
  Grant g;
  g.copy(p);
  Region queue{p[16], reason == 2 ? 2 * page : page};
  Region control{p[17], page};
  const auto value = p[18];
  if (!g.valid(2))
    return reason == 2 ? uint64_t(wrongDevice) : uint64_t(-19);
  if (!queue.valid(queue.bytes, page) || queue.overlaps(params) ||
      !g.separate(queue) || !g.separate(params) ||
      ((reason != 2 || control.va) &&
       (!control.valid(page, page) || control.overlaps(queue) ||
        control.overlaps(params) || !g.separate(control))))
    return reason == 2 ? uint64_t(badDma) : uint64_t(-14);
  auto run = [&](auto io) -> uint64_t {
    auto &memory = *reinterpret_cast<Memory *>(queue.va);
    if (reason == 2)
      return probe(io, memory, value);
    return dispatch(io, g, memory, *reinterpret_cast<Control *>(control.va),
                    reason, value);
  };
  if (g.transport() == Grant::pci)
    return run(PciIo<2>(g));
  return run(MappedIo(reinterpret_cast<volatile uint32_t *>(g.region(0).va)));
}
} // namespace virtio::block

extern "C" [[gnu::visibility("default")]]
uint64_t glenda_entry(uint64_t reason, uint64_t arg) {
  if (reason >= 2 && reason <= 7)
    return virtio::block::invoke(reason, arg);
  return reason == 1 ? virtio::block::negotiate(arg) : 0;
}
