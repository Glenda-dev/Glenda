#include "block.hpp"
#include <stddef.h>
#include <virtio/mmio.hpp>
#include <virtio/pci.hpp>

namespace virtio::block {
#if !__STDC_HOSTED__ && (defined(__x86_64__) || defined(__loongarch64))
using BlockIo = PciIo<2>;
constexpr uintptr_t registers = 0xffffffffe1c00000ull;
#else
using BlockIo = MappedIo;
constexpr uintptr_t registers = 0xffffffffe1000000ull;
#endif
template class Device<BlockIo>;

static uint64_t negotiate(uint64_t offered) {
  constexpr auto supported = version1 | access_platform | read_only | flush;
  return offered & version1 ? offered & supported : 0;
}

Queue::Queue(Memory &memory, uint64_t iova, uint64_t sectors, uint64_t accepted,
             uint64_t epoch, bool translated)
    : mem(memory), base(iova), capacity(sectors), features(accepted),
      generation(epoch) {
  faulted = !epoch || !accepted || negotiate(accepted) != accepted ||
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
  while (i < slots && records[i].live)
    ++i;
  if (i == slots)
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
  mem.ring.publish(submitted++, head);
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
  const auto entry = mem.ring.used.entries[consumed % depth];
  if (entry.head >= slots * 3 || entry.head % 3)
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

#if !__STDC_HOSTED__ && ((defined(__x86_64__) || defined(__loongarch64)) || defined(__aarch64__) ||        \
                         (defined(__riscv) && __riscv_xlen == 64))
// QEMU slot 0 only. The HAL grants a private register window followed by
// two coherent pages (zeroed queue, read buffer) with identity bus addressing.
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

static uint64_t probe(uint64_t base) {
  if (!base || base % page || base > UINT64_MAX - 2 * page)
    return badDma;
  constexpr uintptr_t window = 0xffffffffe1000000ull;
  BlockIo io(reinterpret_cast<volatile uint32_t *>(registers));
  if (io.read32(0) != 0x74726976)
    return badMagic;
  if (!io.read32(8))
    return absent;

  Device<BlockIo> device(io);
  uint64_t features, sectors;
  const auto start = device.start(0x200, base, false, features, sectors);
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

  auto &memory = *reinterpret_cast<Memory *>(window + page);
  Queue queue(memory, base, sectors, features, 1, false);
  const auto result = readPage(device, queue, base + page);
  device.acknowledge();
  return device.reset() ? result : resetFailed;
}
#endif
} // namespace virtio::block

extern "C" [[gnu::visibility("default")]]
uint64_t glenda_entry(uint64_t reason, uint64_t arg) {
#if !__STDC_HOSTED__ && ((defined(__x86_64__) || defined(__loongarch64)) || defined(__aarch64__) ||        \
                         (defined(__riscv) && __riscv_xlen == 64))
  if (reason == 2)
    return virtio::block::probe(arg);
  if (reason >= 3 && reason <= 7) {
    using namespace virtio;
    using namespace virtio::block;
    constexpr uintptr_t window = 0xffffffffe1000000ull;
    BlockIo io(reinterpret_cast<volatile uint32_t *>(registers));
    return Resident<BlockIo>::invoke(
        io, *reinterpret_cast<Memory *>(window + page),
        *reinterpret_cast<Control *>(window + 3 * page), reason, arg);
  }
#endif
  return reason == 1 ? virtio::block::negotiate(arg) : 0;
}
