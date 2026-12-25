#include "block.hpp"
#include <cassert>

using namespace virtio;
using namespace virtio::block;

constexpr uint64_t base = 0x10000;
constexpr Request read_req{Op::read, 512, 0x20000, 512, 17};
constexpr Request write_req{Op::write, 0, 0x21000, 1024, 18};
constexpr Request sync_req{Op::flush_disk, 0, 0, 0, 19};

static void complete(Memory &m, uint32_t head, uint32_t length,
                     uint8_t status) {
  if (head < 3 * slots)
    m.status[head / 3] = status;
  auto &used = m.ring.used;
  used.entries[used.index % depth] = {head, length};
  __atomic_store_n(&used.index, uint16_t(used.index + 1), __ATOMIC_RELEASE);
}

static void malformed(uint32_t head, uint32_t length, uint8_t status) {
  Memory m{};
  Queue q(m, base, 2, version1, 1, false);
  uint64_t cookie = 0;
  assert(q.submit(1, read_req) == Result::ok);
  complete(m, head, length, status);
  assert(q.poll(1, cookie) == Result::fault && cookie == 0);
  assert(q.submit(1, read_req) == Result::fault);
}

int main() {
  assert(glenda_entry(1, version1 | flush | (1ull << 28)) ==
         (version1 | flush));
  assert(!glenda_entry(1, 0) && !glenda_entry(1, flush) &&
         !glenda_entry(2, version1));
  assert(glenda_entry(1, UINT64_MAX) ==
         (version1 | access_platform | flush | read_only));

  Memory m{};
  Queue q(m, base, 2, version1 | flush | access_platform, 7, true);
  uint64_t cookie = 0;
  assert(q.submit(6, read_req) == Result::stale);
  assert(q.submit(7, read_req) == Result::ok);
  assert(q.submit(7, write_req) == Result::ok);
  assert(q.submit(7, sync_req) == Result::ok);
  auto &ring = m.ring;
  assert(ring.avail.index == 3 && ring.avail.heads[2] == 6);
  assert(m.headers[0].sector == 1 && m.headers[1].type == Op::write);
  assert(ring.desc[0].size == 16 && ring.desc[0].link == 1);
  assert(ring.desc[1].flags == (next | writable) &&
         ring.desc[1].address == read_req.iova);
  assert(ring.desc[2].flags == writable && ring.desc[2].size == 1);
  assert(ring.desc[4].flags == next && ring.desc[4].size == 1024);
  assert(ring.desc[6].link == 8 && ring.desc[8].flags == writable);
  complete(m, 3, 1, 1);
  complete(m, 6, 1, 2);
  complete(m, 0, 513, 0);
  assert(q.poll(6, cookie) == Result::stale && cookie == 0);
  assert(q.poll(7, cookie) == Result::io_error && cookie == 18);
  assert(q.poll(7, cookie) == Result::unsupported && cookie == 19);
  assert(q.poll(7, cookie) == Result::ok && cookie == 17);
  assert(q.poll(7, cookie) == Result::empty);
  for (unsigned i = 0; i < 65536; ++i) {
    assert(q.submit(7, read_req) == Result::ok);
    complete(m, 0, 513, 0);
    assert(q.poll(7, cookie) == Result::ok);
  }
  assert(ring.avail.index == 3 && ring.used.index == 3);
  for (unsigned i = 0; i < slots; ++i)
    assert(q.submit(7, read_req) == Result::ok);
  assert(q.submit(7, write_req) == Result::busy);
  complete(m, 0, 513, 0);
  complete(m, 0, 513, 0);
  assert(q.poll(7, cookie) == Result::ok);
  assert(q.poll(7, cookie) == Result::fault);

  Memory other{};
  Queue ro(other, base, 2, version1 | read_only, 1, false);
  assert(ro.submit(1, write_req) == Result::unsupported);
  assert(ro.submit(1, sync_req) == Result::unsupported);
  const Request invalid[] = {{Op::read, 1, 0, 512, 0},
                             {Op::read, 1024, 0, 512, 0},
                             {Op::read, 0, 0, 0, 0},
                             {Op::read, 0, 0, 513, 0},
                             {Op::read, UINT64_MAX - 511, 0, 512, 0},
                             {Op::read, 0, UINT64_MAX, 512, 0},
                             {Op::read, 0, base, 512, 0}};
  for (auto r : invalid)
    assert(ro.submit(1, r) == Result::invalid);
  Queue no_translation(other, base, 2, version1, 1, true);
  assert(no_translation.submit(1, read_req) == Result::fault);
  assert(other.ring.avail.index == 0);
  malformed(1, 513, 0);
  malformed(3, 513, 0);
  malformed(UINT32_MAX, 513, 0);
  malformed(0, 512, 0);
  malformed(0, 514, 0);
  malformed(0, 0, 1);
  malformed(0, 513, 0xff);
}
