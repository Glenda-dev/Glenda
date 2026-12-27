// A single producer/consumer owns the B2 ring. Its sibling observes
// publication but never acknowledges or edits any slot or cursor.
#define _GNU_SOURCE
#include <pthread.h>
#include <unistd.h>

typedef unsigned long U;
static _Atomic U ready, permit, returned;
static int pid;
static U load(U addr) {
  return __c11_atomic_load((_Atomic U *)addr, __ATOMIC_ACQUIRE);
}

static void *producer(void *arg) {
  // First GUB1 after the main thread. Validate the actual tid and RX.
  const U *binding = (void *)(0x80000 + 8 * 4096);
  if (binding[0] != 0x131425547UL || binding[2] != (U)gettid() ||
      binding[5] != 0x80000) {
    ready = 1;
    return NULL;
  }
  ready = binding[5];
  for (U i = 1; i <= 128; ++i) {
    while (permit < i) {
    }
    int ok = getpid() == pid;
    __c11_atomic_store(&returned, ok ? i : ~0UL, __ATOMIC_RELAXED);
    if (!ok)
      return NULL;
  }
  while (permit == 128) {
  }
  return arg;
}

int main(void) {
  pthread_t tid;
  pid = getpid();
  if (pthread_create(&tid, NULL, producer, &pid))
    return 51;
  while (!ready) {
  }
  U rx = ready;
  if (rx != 0x80000 || load(rx) != 0x131525147UL || load(rx + 48) != rx)
    return 52;
  U tx = load(rx + 40), epoch = load(rx + 24), seq = load(rx + 128);
  if (tx != rx + 4 * 4096 || !epoch || ((load(rx + 8) >> 32) & 255) != 4)
    return 53;
  for (U i = 1; i <= 128; i++) {
    if (load(rx + 64) != seq || load(rx + 72) != seq)
      return 54;
    permit = i;
    U offset = 2048 + 128 * (seq & 15);
    // The owner cannot reuse this slot before the next permit. Only
    // acquire of cq_tail, not a side channel, publishes the record.
    U tail;
    while ((tail = load(rx + 128)) == seq) {
      if (__c11_atomic_load(&returned, __ATOMIC_RELAXED) == ~0UL)
        return 55;
    }
    ++seq;
    if (tail != seq || load(rx + 64) != seq || load(rx + offset) != seq ||
        load(rx + offset + 32) != seq || load(rx + offset + 48) != epoch ||
        load(rx + offset + 8) || load(rx + offset + 16) ||
        load(tx + offset + 8) != seq)
      return 56;
    while (load(rx + 72) != seq) {
    }
    while (__c11_atomic_load(&returned, __ATOMIC_RELAXED) < i) {
    }
  }
  permit = 129;
  void *result;
  if (pthread_join(tid, &result) || result != &pid)
    return 57;
  static const char line[] = "native window observed=128 wraps=8 ack=ok\n";
  return write(1, line, sizeof line - 1) != sizeof line - 1;
}
