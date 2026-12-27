#pragma once
#include <virtio/grant.hpp>
#include <virtio/transport.hpp>

#if __STDC_HOSTED__
#include <chrono>
#include <new>
#else
inline void *operator new(size_t, void *address) noexcept { return address; }
#endif

extern "C" uint64_t glenda_entry(uint64_t reason, uint64_t arg);

namespace virtio::block {
constexpr uint64_t read_only = 1u << 5, flush = 1u << 9;
constexpr uint16_t depth = 32, slots = depth / 3;
enum class Op : uint32_t { read = 0, write = 1, flush_disk = 4 };
struct Header {
  Op type;
  uint32_t reserved;
  uint64_t sector;
};
static_assert(sizeof(Header) == 16);
struct Memory {
  Split<depth> ring;
  Header headers[slots];
  uint8_t status[slots];
};
// The caller owns the register window and a fresh zeroed Memory mapping.
// Keep both alive until reset succeeds, even if setup or notification fails.
// Only construct a Queue with the outputs of a successful start.
template <class IO> class Device {
  BlockMmio<IO> transport;

public:
  explicit Device(IO &registers) : transport(registers) {}

  StartResult start(size_t span, uint64_t base, bool translated,
                    uint64_t &accepted, uint64_t &sectors,
                    uint16_t *chosen = nullptr) {
    static_assert(offsetof(Memory, ring) == 0);
    if (base > UINT64_MAX - sizeof(Memory))
      return StartResult::invalidMapping;
    return transport.template start<depth>(
        span, base, translated,
        [](uint64_t offered) { return glenda_entry(1, offered); }, accepted,
        sectors, chosen);
  }
  bool ready() const { return transport.ready(); }
  bool notify() { return transport.notify(); }
  uint32_t acknowledge() { return transport.acknowledge(); }
  bool reset() { return transport.reset(); }
};

struct Request {
  Op op;
  uint64_t offset, iova;
  uint32_t bytes;
  uint64_t cookie;
};
enum class Result {
  ok,
  invalid,
  busy,
  unsupported,
  stale,
  empty,
  fault,
  io_error
};

// Single writer. Pass fresh zeroed, contiguous IOVA memory after negotiation
// and queue setup. The transport owns reset, DRIVER_OK, notification and IRQ.
class Queue {
  struct Record {
    bool live{};
    uint32_t expected;
    uint64_t cookie;
  };
  Memory &mem;
  uint64_t base, capacity, features, generation;
  Record records[slots];
  uint16_t ringSize;
  uint16_t submitted{}, consumed{}, active{};
  bool faulted{};

public:
  Queue(Memory &memory, uint64_t iova, uint64_t sectors, uint64_t accepted,
        uint64_t epoch, bool translated, uint16_t size = depth);
  unsigned maxBatch() const { return ringSize / 4; }
  Queue(const Queue &) = delete;
  Queue &operator=(const Queue &) = delete;
  bool covers(uint64_t offset, uint64_t bytes) const {
    return offset <= UINT64_MAX - bytes && (offset + bytes) / 512 <= capacity;
  }
  Result submit(uint64_t epoch, const Request &request);
  Result poll(uint64_t epoch, uint64_t &cookie);
};

// A trusted, serialized host owns the first four words. Words 5..7
// report published chains, consumed chains and doorbells on a successful
// preload, or timeout ticks, maximum gap and samples on a timed failure.
// The host reads these after the call, outside DMA mappings. The rest of this
// control page remains private to the driver until confirmed reset.
struct Control {
  uint64_t dma, bytes, length, clockHz;
  enum class State : uint64_t { idle, quarantine, running, submitted } state;
  uint64_t timeoutTicks, maxSampleGap, samples;
  alignas(16) unsigned char storage[4096 - 64 - sizeof(Grant) - 16];
  Grant binding;
  uint64_t queueVA, controlVA;
};
static_assert(sizeof(Control) == 4096);
static_assert(offsetof(Control, timeoutTicks) == 5 * sizeof(uint64_t));

template <class IO> class Resident {
  // Negative errno values returned by the resident ABI.
  enum Error : int64_t {
    ioFailure = -5,
    busy = -16,
    noDevice = -19,
    invalid = -22,
    overflow = -75,
    unsupported = -95,
    timedOut = -110,
    inProgress = -115
  };
  IO io;
  Device<IO> device;
  uint64_t dma, granted;
  union {
    Queue queue;
  };

  struct Batch {
    uint64_t offset, tag, bytes;
    unsigned count, completed, pending;
    int64_t error;
    bool preload, interrupt;
    uint8_t reason;
  } batch{};
  uint32_t lastTicket{};

  Resident(IO registers, uint64_t base, uint64_t size)
      : io(registers), device(io), dma(base), granted(size) {}

  uint64_t ticks() {
    uint64_t t = 0;
#if __STDC_HOSTED__
    if constexpr (requires { io.testTicks(); })
      return io.testTicks();
    // A stopped QEMU guest has no running guest counter. Hosted transport
    // tests use a monotonic host counter in nanoseconds instead.
    t = std::chrono::duration_cast<std::chrono::nanoseconds>(
            std::chrono::steady_clock::now().time_since_epoch())
            .count();
#elif defined(__aarch64__)
    asm volatile("mrs %0, cntpct_el0" : "=r"(t));
#elif defined(__loongarch64)
    asm volatile("rdtime.d %0, $zero" : "=r"(t));
#elif defined(__riscv)
    asm volatile("rdtime %0" : "=r"(t));
#elif defined(__x86_64__)
    uint32_t lo, hi;
    asm volatile("lfence; rdtsc" : "=a"(lo), "=d"(hi)::"memory");
    t = uint64_t(hi) << 32 | lo;
#endif
    return t;
  }

  int64_t transfer(Control &control, uint64_t reason, uint64_t offset) {
    const bool runtime = (control.length & phaseMask) == submitIo;
    const auto ticket = uint32_t(control.length >> 16);
    const auto ioBytes = uint64_t(uint16_t(control.length)) * 512;
    if (runtime) {
      if (!ticket || ticket <= lastTicket || (offset & 511) != 1 ||
          (reason == 6) != (ioBytes == 0))
        return invalid;
      offset -= 1;
    } else if ((control.length & phaseMask) == collectIo) {
      return invalid;
    }
    const bool irqRead = reason == 4 && (control.length & ~15ull) == irqTag;
    const bool interrupt = runtime || irqRead;
    const bool preload =
        irqRead || (reason == 4 && (control.length & ~15ull) == preloadTag);
    unsigned count = 1;
    if (preload) {
      count = control.length & 15;
      if (!count || count > preloadCount || (count & (count - 1)))
        return invalid;
      if (count > queue.maxBatch())
        count = queue.maxBatch();
    }
    unsigned published = 0;
    uint64_t bytes = 0;
    Request request{Op::flush_disk, 0, 0, 0, 1};
    if (reason == 6) {
      if (offset)
        return invalid;
    } else {
      const auto length = preload ? chunkBytes : runtime ? ioBytes : control.length;
      if (!length || length > chunkBytes || (offset | length) % 512)
        return invalid;
      bytes = length * count;
      if (bytes > granted || offset > granted - bytes ||
          !queue.covers(offset, bytes))
        return invalid;
      request = {reason == 4 ? Op::read : Op::write, offset, dma + offset,
                 uint32_t(length), 1};
    }
    // One exclusive owner. All DMA extents were checked before publication.
    // No slot is reused until the entire set of independent reads retires.
    for (; published < count; ++published) {
      switch (queue.submit(1, request)) {
      case Result::invalid:
        return invalid;
      case Result::unsupported:
        return unsupported;
      case Result::ok:
        break;
      default:
        control.state = Control::State::quarantine;
        return ioFailure;
      }
      control.state = Control::State::quarantine;
      request.iova += request.bytes;
      request.offset += request.bytes;
      ++request.cookie;
    }

    if (runtime)
      lastTicket = ticket;
    batch = {offset, control.length, bytes, published, 0,
             (1u << count) - 1, 0, preload, interrupt, uint8_t(reason)};
    if (!device.notify())
      return ioFailure;
    if (interrupt) {
      control.state = Control::State::submitted;
      return inProgress;
    }
    return collect(control);
  }

  int64_t collect(Control &control) {
    auto &[offset, tag, bytes, count, completed, pending, error, preload,
           interrupt, reason] = batch;
    control.state = Control::State::quarantine;
    // A flush can include host writeback for the complete private layer.
    // Use elapsed platform time, not the speed of this CPU's polling loop.
    const auto start = ticks();
    uint64_t previous = start, maxGap = 0, samples = 0;
    for (unsigned i = 0; control.clockHz || i < 10000000; ++i) {
      uint64_t cookie{};
      auto result = queue.poll(1, cookie);
      if (result == Result::empty) {
        if (interrupt) {
          if (!device.ready())
            return ioFailure;
          control.state = Control::State::submitted;
          return inProgress;
        }
        // Check for NEEDS_RESET periodically without trapping on every poll.
        if (i % 16384 != 16383)
          continue;
        if (!device.ready())
          return ioFailure;
        if (!control.clockHz)
          continue;
        const auto now = ticks();
        ++samples;
        if (now - previous > maxGap)
          maxGap = now - previous;
        previous = now;
        if (now - start < 15 * control.clockHz)
          continue;
        // Completion can race the MMIO status read or clock sample. Check
        // once at expiry without waiting again or resubmitting the request.
        result = queue.poll(1, cookie);
        if (result == Result::empty) {
          control.timeoutTicks = now - start;
          control.maxSampleGap = maxGap;
          control.samples = samples;
          return timedOut;
        }
      }
      if (result != Result::ok && result != Result::io_error &&
          result != Result::unsupported)
        return ioFailure;
      if (!cookie || cookie > count || !(pending & (1u << (cookie - 1))))
        return ioFailure;
      pending &= ~(1u << (cookie - 1));
      ++completed;
      // A reported device error ends this request, not its DMA siblings.
      if (result == Result::io_error)
        error = ioFailure;
      else if (result == Result::unsupported && !error)
        error = unsupported;
      if (pending)
        continue;
      // The dedicated interrupt adapter owns ISR acknowledgment until
      // the batch retires. Never infer used records from an IRQ count.
      if (!interrupt)
        device.acknowledge();
      if (!device.ready())
        return ioFailure;
      control.state = Control::State::running;
      if (error)
        return error;
      if (preload) {
        control.timeoutTicks = count;
        control.maxSampleGap = completed;
        control.samples = 1;
      }
      return bytes;
    }
    // The no-clock fallback uses the original finite poll budget.
    control.timeoutTicks = control.maxSampleGap = control.samples = 0;
    return timedOut;
  }

public:
  // Private resident host encoding, never accepted from a storage caller.
  // Older drivers reject this tag as an oversized single transfer.
  static constexpr unsigned preloadCount = 8;
  static constexpr uint64_t preloadTag = 0x3142524700000000ull;
  static constexpr uint64_t irqTag = 0x3149524700000000ull;
  static constexpr uint64_t collectTag = 0x3143524700000000ull;
  // Runtime extension of the same private control word: phase (16),
  // strictly increasing ticket scoped to this attachment (32), sectors
  // (16). The odd offset is mandatory: a driver predating these tags
  // rejects even a FLUSH, whose legacy ABI otherwise ignores length.
  static constexpr uint64_t phaseMask = 0xffff000000000000ull;
  static constexpr uint64_t submitIo = 0x5342000000000000ull;
  static constexpr uint64_t collectIo = 0x4342000000000000ull;
  static constexpr uint64_t chunkBytes = 4u << 20;
  static_assert(preloadCount <= slots);
  static constexpr uint64_t windowBytes = 256u << 20;
  static int64_t invoke(IO registers, Memory &memory, Control &control,
                        uint64_t reason, uint64_t arg) {
    static_assert(sizeof(Resident) <= sizeof(control.storage));
    static_assert(alignof(Resident) <= alignof(Control));
    using State = Control::State;
    auto &state = control.state;
    auto current = [&] {
      return __builtin_launder(reinterpret_cast<Resident *>(control.storage));
    };
    if (reason == 7) {
      if (arg)
        return invalid;
      if (state == State::idle)
        return 0;
      state = State::quarantine;
      if (!current()->device.reset())
        return timedOut;
      state = State::idle;
      return 0;
    }
    if (state == State::submitted) {
      const auto &batch = current()->batch;
      if ((batch.tag & phaseMask) == submitIo) {
        if ((control.length & phaseMask) != collectIo)
          return busy;
        if (arg != batch.offset + 1 || reason != batch.reason ||
            (control.length ^ batch.tag) != (submitIo ^ collectIo))
          return invalid;
        return current()->collect(control);
      }
      if (reason != 4 || (control.length & ~15ull) != collectTag)
        return busy;
      if (arg != batch.offset || (control.length & 15) != (batch.tag & 15))
        return invalid;
      return current()->collect(control);
    }
    if (reason >= 4 && reason <= 6)
      return state == State::running ? current()->transfer(control, reason, arg)
                                     : noDevice;
    if (reason != 3)
      return invalid;
    if (state != State::idle)
      return busy;
    const auto dma = control.dma;
    const auto size = control.bytes;
    if (!arg || !dma || (arg | dma) % 4096 || arg > UINT64_MAX - 4096 ||
        (size != windowBytes && size != (512ull << 20) &&
         size != (1ull << 30) && size != (2ull << 30) && size != (4ull << 30) &&
         size != (6ull << 30) && size != (8ull << 30)) ||
        dma > UINT64_MAX - size || (arg < dma + size && dma < arg + 4096))
      return invalid;
    if (registers.read32(0) != 0x74726976)
      return noDevice;
    if (!registers.read32(8))
      return 0;
    if (registers.read32(4) != 2 || registers.read32(8) != 2)
      return noDevice;

    // Reset does not clear the split ring's producer/consumer indices.
    memory.ring.avail.index = memory.ring.used.index = 0;
    memory.ring.avail.flags = memory.ring.used.flags = 0;
    auto *session = new (control.storage) Resident(registers, dma, size);
    uint64_t features{}, sectors{};
    uint16_t chosen{};
    const auto result =
        session->device.start(0x108, arg, false, features, sectors, &chosen);
    if (result == StartResult::wrongDevice)
      return noDevice;
    state = State::quarantine;
    if (result == StartResult::resetTimeout)
      return timedOut;
    if (result != StartResult::ok || !sectors)
      return ioFailure;
    if (sectors > INT64_MAX / 512)
      return overflow;
    new (&session->queue) Queue(memory, arg, sectors, features, 1, false, chosen);
    state = State::running;
    return sectors * 512;
  }
};

// The control page belongs to this instance until the stop succeeds. It
// also holds the generation floor for any subsequent attachment.
template <class IO>
int64_t dispatch(IO io, const Grant &grant, Memory &memory, Control &control,
                 uint64_t reason, uint64_t arg) {
  using State = Control::State;
  if (!grant.valid(2))
    return -19;
  const uint64_t queueVA = reinterpret_cast<uint64_t>(&memory);
  const uint64_t controlVA = reinterpret_cast<uint64_t>(&control);
  if (control.state != State::idle || reason != 3) {
    if (!control.binding.same(grant) || control.queueVA != queueVA ||
        control.controlVA != controlVA)
      return -116;
  } else if (control.binding.words[15] == grant.words[15] &&
             grant.generation() <= control.binding.generation()) {
    return -116;
  }
  if (control.state != State::idle && control.state != State::running &&
      control.state != State::quarantine && control.state != State::submitted)
    return -5;
  const bool starting = control.state == State::idle && reason == 3;
  const auto result = Resident<IO>::invoke(io, memory, control, reason, arg);
  if (starting && control.state != State::idle) {
    control.binding.copy(grant.words);
    control.queueVA = queueVA;
    control.controlVA = controlVA;
  }
  return result;
}
} // namespace virtio::block
