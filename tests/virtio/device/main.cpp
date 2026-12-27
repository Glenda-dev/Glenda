#include "block.hpp"
#include <cassert>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <new>
#include <sys/mman.h>
#include <unistd.h>
#include <virtio/pci.hpp>

using namespace virtio::block;

struct Qtest {
  unsigned base;

  static unsigned command(const char *name, unsigned address,
                          unsigned value = 0) {
    char line[128];
    if (name[0] == 'r' || name[0] == 'i')
      std::printf("%s 0x%x\n", name, address);
    else
      std::printf("%s 0x%x 0x%x\n", name, address, value);
    std::fflush(stdout);
    assert(std::fgets(line, sizeof line, stdin) &&
           !std::strncmp(line, "OK", 2));
    return std::strtoul(line + 2, nullptr, 0);
  }
  template <class T> T load(unsigned offset) const {
    // Pace status polls against the separate QEMU process during host fsync.
    if ((sizeof(T) == 4 && offset == 0x70) || (sizeof(T) == 1 && offset == 20))
      usleep(500);
    return command(sizeof(T) == 4   ? "readl"
                   : sizeof(T) == 2 ? "readw"
                                    : "readb",
                   base + offset);
  }
  template <class T> void store(unsigned offset, T value) {
    command(sizeof(T) == 4   ? "writel"
            : sizeof(T) == 2 ? "writew"
                             : "writeb",
            base + offset, value);
  }
  uint32_t read32(unsigned offset) { return load<uint32_t>(offset); }
  void write32(unsigned offset, uint32_t value) { store(offset, value); }
};

static virtio::Grant configure(Qtest bar, bool ecam) {
  // Slot 4 function 0, Q35 config ports or LoongArch virt ECAM.
  auto read = [ecam](unsigned off) {
    if (ecam) return Qtest::command("readl", 0x20020000 + off);
    Qtest::command("outl", 0xcf8, 0x80002000 + off);
    return Qtest::command("inl", 0xcfc);
  };
  auto write = [ecam](unsigned off, unsigned value) {
    if (ecam) { Qtest::command("writel", 0x20020000 + off, value); return; }
    Qtest::command("outl", 0xcf8, 0x80002000 + off);
    Qtest::command("outl", 0xcfc, value);
  };
  assert(read(0) == 0x10421af4);
  virtio::Grant grant{{virtio::Grant::magic, 1, 2, virtio::Grant::pci}};
  grant.words[14] = 4 << 3;
  grant.words[15] = 1;
  unsigned seen = 0, count = 0;
  for (auto pos = read(0x34) & 255; pos;) {
    assert(++count <= 48 && pos >= 0x40 && pos % 4 == 0);
    auto cap = read(pos);
    auto kind = cap >> 24;
    if ((cap & 255) == 9 && kind >= 1 && kind <= 4) {
      const auto offset = read(pos + 8), bytes = read(pos + 12);
      assert((read(pos + 4) & 255) == 4 && !(seen & (1u << kind)) &&
             ((cap >> 16) & 255) >= (kind == 2 ? 20u : 16u) && offset < 16384 &&
             bytes <= 16384 - offset);
      grant.words[6 + 2 * (kind - 1)] = uint64_t(bar.base) + offset;
      grant.words[7 + 2 * (kind - 1)] = bytes;
      if (kind == 2)
        grant.words[5] = read(pos + 16);
      seen |= 1u << kind;
    }
    pos = (cap >> 8) & 255;
  }
  assert(seen == 30);
  write(0x20, bar.base);
  write(0x24, 0);
  write(4, 0x406);
  assert(grant.valid(2));
  return grant;
}

template <class IO> void exercise(IO io, const char *path, uint64_t ram, unsigned skip = 0) {
  // Wait for QEMU to create the RAM backend before opening it.
  assert(io.read32(8) == 2);
  constexpr unsigned offset = 16 << 20;
  const uint64_t base = ram + offset;
  int fd = open(path, O_RDWR);
  assert(fd >= 0);
  constexpr size_t span = 4096 + Resident<IO>::windowBytes;
  // LoongArch virt maps the first 256 MiB low and the rest above 2 GiB.
  void *mapping = mmap(nullptr, span, PROT_READ | PROT_WRITE, MAP_SHARED, fd, offset + skip);
  assert(mapping != MAP_FAILED);
  close(fd);
  static_assert(sizeof(Memory) <= 4096 && offsetof(Memory, ring) == 0);
  auto &memory = *new (mapping) Memory{};
  auto *data = static_cast<unsigned char *>(mapping) + 4096;
  Device device(io);
  uint64_t features{}, sectors{};
  assert(!device.ready() && !device.notify());
  assert(device.start(0x200, base, true, features, sectors) ==
         virtio::StartResult::invalidFeatures);
  assert((io.read32(0x70) & 128) && !device.notify());
  assert(device.start(0x200, base, false, features, sectors) ==
         virtio::StartResult::ok);
  assert(device.ready());
  assert(features == (virtio::version1 | flush) && sectors == (256 << 11));
  assert(io.read32(0x70) == 15 && io.read32(0x44) == 1);
  Queue queue(memory, base, sectors, features, 1, false);
  assert(queue.submit(1, {Op::write, sectors * 512, base + 4096, 512, 0}) ==
         Result::invalid);
  uint64_t counter{};
  auto run = [&](Op op, uint64_t position) {
    const bool transfer = op != Op::flush_disk;
    Request request{op, position, transfer ? base + 4096 : 0,
                    transfer ? 512u : 0u, ++counter};
    assert(queue.submit(1, request) == Result::ok);
    assert(device.notify());
    const auto deadline =
        std::chrono::steady_clock::now() + std::chrono::seconds(15);
    while (std::chrono::steady_clock::now() < deadline) {
      if (!(device.acknowledge() & 1)) {
        usleep(100);
        continue;
      }
      uint64_t cookie{};
      assert(queue.poll(1, cookie) == Result::ok && cookie == counter);
      assert(queue.poll(1, cookie) == Result::empty);
      return;
    }
    std::fprintf(stderr, "completion timeout, request %llu\n",
                 static_cast<unsigned long long>(counter));
    assert(false && "completion timeout");
  };
  run(Op::read, 512);
  for (unsigned i = 0; i < 512; ++i)
    assert(data[i] == i % 256);
  for (unsigned i = 0; i < 512; ++i)
    data[i] = 255 - i % 256;
  run(Op::write, 2048);
  run(Op::flush_disk, 0);
  std::memset(data, 0, 512);
  run(Op::read, 2048);
  for (unsigned i = 0; i < 512; ++i)
    assert(data[i] == 255 - i % 256);
  assert(device.reset() && !device.notify());
  assert(io.read32(0x44) == 0);
  Control control{};
  control.dma = base + 4096;
  control.bytes = Resident<IO>::windowBytes;
  control.clockHz = 1'000'000'000;
  auto call = [&](uint64_t reason, uint64_t arg) {
    return Resident<IO>::invoke(io, memory, control, reason, arg);
  };
  constexpr int64_t capacity = 256 << 20, chunk = 1 << 20;
  assert(call(3, base) == capacity);
  assert(call(3, base) == -16);
  control.length = chunk;
  assert(call(4, 0) == chunk);
  for (unsigned i = 0; i < 512; ++i) {
    assert(data[512 + i] == i % 256);
    assert(data[2048 + i] == 255 - i % 256);
  }
  auto *tail = data + capacity - 4 * chunk;
  for (unsigned i = 0; i < 4 * chunk; ++i)
    tail[i] = i % 256;
  control.length = 4 * chunk;
  assert(call(5, capacity - 4 * chunk) == 4 * chunk);
  assert(call(6, 0) == 0);
  std::memset(tail, 0, 4 * chunk);
  control.length = chunk;
  for (int64_t pos = 0; pos < capacity; pos += chunk) {
    const auto bytes = call(4, pos);
    if (bytes != chunk)
      std::fprintf(stderr, "readback offset %lld returned %lld\n",
                   static_cast<long long>(pos), static_cast<long long>(bytes));
    assert(bytes == chunk);
  }
  for (unsigned i = 0; i < 4 * chunk; ++i)
    assert(tail[i] == i % 256);
  // Compare the original landing data across all eight parallel reads,
  // including the boundary that was last flushed to persistent media.
  using Driver = Resident<IO>;
  constexpr int64_t batch = Driver::preloadCount * Driver::chunkBytes;
  control.length = Driver::preloadTag | Driver::preloadCount;
  for (int64_t pos = 0; pos < capacity; pos += batch) {
    std::memset(data + pos, 0x42, batch);
    assert(call(4, pos) == batch);
    assert(control.timeoutTicks == Driver::preloadCount &&
           control.maxSampleGap == Driver::preloadCount && control.samples == 1);
    for (int64_t i = pos; i < pos + batch; ++i) {
      uint8_t want = 0;
      if ((512 <= i && i < 1024) || i >= capacity - 4 * chunk)
        want = i % 256;
      else if (2048 <= i && i < 2560)
        want = 255 - i % 256;
      assert(data[i] == want);
    }
  }
  control.length = chunk;
  assert(call(7, 0) == 0 && !io.read32(0x44));
  assert(call(3, base) == capacity);
  assert(call(4, capacity - chunk) == chunk);
  assert(call(7, 0) == 0 && !io.read32(0x44));
  munmap(mapping, span);
  std::fprintf(stderr,
               "modern virtio, depth %u, %lu sectors, "
               "read/write/flush/256 MiB readback/batched scan/reset passed\n",
               unsigned(depth), static_cast<unsigned long>(sectors));
}

int main(int argc, char **argv) {
  assert(argc == 5);
  Qtest io{unsigned(std::strtoul(argv[2], nullptr, 0))};
  auto ram = std::strtoull(argv[3], nullptr, 0);
  const bool ecam = !std::strcmp(argv[4], "loongarch64");
  if (ecam || !std::strcmp(argv[4], "x86_64")) {
    auto grant = configure(io, ecam);
    exercise(virtio::PciIo<2, Qtest>(grant), argv[1], ram, ecam ? 256 << 20 : 0);
  } else {
    exercise(io, argv[1], ram);
  }
}
