#include "khi.h"
#include <assert.h>
#include <pthread.h>
#include <sched.h>

#define BASE 0x40000000ull
static uint64_t ram[2048];
static struct khi_context ctx = {
    .ram = (uintptr_t)ram, .desc = BASE, .avail = BASE + 1024,
    .used = BASE + 2048, .pool = BASE + 4096};
static pthread_barrier_t barrier;
static uint64_t issued[32];

static void *producer(void *arg) {
  unsigned index = (uintptr_t)arg;
  uint64_t tickets[16];
  for (unsigned i = 0; i < 16; i++) {
    int rc;
    while ((rc = khi_prepare(&ctx, &tickets[i], KHI_DEVICE_NEXT, 1, 1, 1,
                             index + i, 0, 0)) == -7)
      sched_yield();
    assert(rc == 0);
  }
  pthread_barrier_wait(&barrier);
  for (unsigned i = 0; i < 16; i++) {
    int rc;
    while ((rc = khi_commit(&ctx, tickets[i], &issued[index + i])) == -7)
      sched_yield();
    assert(rc == 0);
  }
  return NULL;
}

int main(void) {
  uint64_t ticket, reply[8];
  uint16_t *avail = khi_view(&ctx, ctx.avail, 132);
  uint16_t *used = khi_view(&ctx, ctx.used, 516);
  uint32_t *items = khi_view(&ctx, ctx.used + 4, 512);
  assert(khi_prepare(&ctx, &ticket, 1, 0, 0, 0, 0, 0, 0) == 0);
  assert(!avail[1] && !ctx.published);
  items[1] = 64;
  used[1] = 1;
  assert(khi_reap(&ctx, reply) == -8);
  used[1] = 0;
  assert(khi_discard(&ctx, ticket) == 0);
  assert(khi_commit(&ctx, ticket, reply) == -8);
  assert(khi_discard(&ctx, ticket) == -8);
  assert(pthread_barrier_init(&barrier, NULL, 2) == 0);
  for (unsigned r = 0; r < 64; r++) {
    pthread_t a, b;
    assert(!pthread_create(&a, NULL, producer, NULL));
    assert(!pthread_create(&b, NULL, producer, (void *)16));
    assert(!pthread_join(a, NULL) && !pthread_join(b, NULL));
    assert(khi_submit(&ctx, 1, 0, 0, 0, 0, 0, 0) == -7);
    for (unsigned i = 0; i < 32; i++) {
      uint64_t seq = issued[i];
      assert(seq > ctx.reaped && seq <= ctx.published);
      unsigned head = avail[2 + (seq - 1) % 64];
      uint64_t *p = khi_view(&ctx, ctx.pool + head * 64, 128);
      assert(p[1] == seq && p[5] == i);
      p[8] = seq;
      unsigned off = (ctx.reaped + i) % 64;
      items[2 * off] = head;
      items[2 * off + 1] = 64;
    }
    khi_publish(used + 1, (uint16_t)ctx.published);
    for (unsigned i = 0; i < 32; i++)
      assert(!khi_reap(&ctx, reply) && reply[0] == issued[i]);
    assert(khi_reap(&ctx, reply) == -7);
  }
  assert(!pthread_barrier_destroy(&barrier));
}
