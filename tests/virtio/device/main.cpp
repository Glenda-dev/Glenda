#include "block.hpp"
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <new>
#include <sys/mman.h>
#include <unistd.h>

using namespace virtio::block;

struct Qtest {
  unsigned base;
  unsigned command(const char *name, unsigned offset, unsigned value = 0) {
    char line[128];
    if (name[0] == 'r')
      std::printf("readl 0x%x\n", base + offset);
    else
      std::printf("writel 0x%x 0x%x\n", base + offset, value);
    std::fflush(stdout);
    assert(std::fgets(line, sizeof line, stdin) &&
           !std::strncmp(line, "OK", 2));
    return std::strtoul(line + 2, nullptr, 0);
  }
  unsigned read32(unsigned offset) {
    // Pace status polls against the separate QEMU process during host fsync.
    if (offset == 0x70)
      usleep(500);
    return command("readl", offset);
  }
  void write32(unsigned offset, unsigned value) {
    command("writel", offset, value);
  }
};

int main(int argc, char **argv) {
  assert(argc == 4);
  Qtest io{unsigned(std::strtoul(argv[2], nullptr, 0))};
  // Wait for QEMU to create the RAM backend before opening it.
  assert(io.read32(8) == 2);
  constexpr unsigned offset = 16 << 20;
  const uint64_t base = std::strtoull(argv[3], nullptr, 0) + offset;
  int fd = open(argv[1], O_RDWR);
  assert(fd >= 0);
  constexpr size_t span = 4096 + Resident<Qtest>::windowBytes;
  void *mapping =
      mmap(nullptr, span, PROT_READ | PROT_WRITE, MAP_SHARED, fd, offset);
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
    for (int i = 0; i < 5000; ++i) {
      if (!(device.acknowledge() & 1)) {
        usleep(100);
        continue;
      }
      uint64_t cookie{};
      assert(queue.poll(1, cookie) == Result::ok && cookie == counter);
      assert(queue.poll(1, cookie) == Result::empty);
      return;
    }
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
  control.bytes = Resident<Qtest>::windowBytes;
  auto call = [&](uint64_t reason, uint64_t arg) {
    return Resident<Qtest>::invoke(io, memory, control, reason, arg);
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
  for (int64_t pos = 0; pos < capacity; pos += chunk)
    assert(call(4, pos) == chunk);
  for (unsigned i = 0; i < 4 * chunk; ++i)
    assert(tail[i] == i % 256);
  assert(call(7, 0) == 0 && !io.read32(0x44));
  assert(call(3, base) == capacity);
  assert(call(4, capacity - chunk) == chunk);
  assert(call(7, 0) == 0 && !io.read32(0x44));
  munmap(mapping, span);
  std::fprintf(stderr,
               "modern MMIO, depth %u, %lu sectors, "
               "read/write/flush/256 MiB readback/reset passed\n",
               unsigned(depth), static_cast<unsigned long>(sectors));
}
