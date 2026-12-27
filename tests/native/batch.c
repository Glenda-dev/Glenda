// Direct ABI 1 batch submissions. Each thread owns one SQ and one CQ.
#define _GNU_SOURCE
#include <pthread.h>
#include <string.h>
#include <unistd.h>
typedef unsigned long U;
extern void glenda_invoke(U, U, U, U, U, U, U *);
static U process, clock_h, pid;
static _Atomic U full[2];
static U handle(const char *name) {
  const U *boot = (void *)0x50000;
  const U *cap = boot + 8 + (unsigned)boot[6] + 2 * (boot[6] >> 32);
  for (U i = 0; i < boot[7]; i++, cap += 3)
    if (cap[0] >> 32 == strlen(name) &&
        !memcmp((char *)boot + (unsigned)cap[0], name, strlen(name)))
      return cap[2];
  return 0;
}
struct ring {
  U rx, tx, epoch, self, proxy;
};
static U load(U p) {
  return __c11_atomic_load((_Atomic U *)p, __ATOMIC_ACQUIRE);
}
static int invoke(struct ring *r, U method, U epoch, U seq, U count,
                  long status, U n, U end) {
  U ret[3] = {};
  __atomic_thread_fence(__ATOMIC_RELEASE);
  glenda_invoke(r->self, method, epoch, seq, count, 0, ret);
  __atomic_thread_fence(__ATOMIC_ACQUIRE);
  return (long)ret[0] != status || ret[1] != n || ret[2] != end;
}
static void fill(struct ring *r, U seq, U cookie, int sleep) {
  static const U pause[2] = {0, 2000000};
  U sq[16] = {r->proxy, cookie};
  sq[5] = sleep ? 3 + (36UL << 32) : 1 + (12UL << 32);
  sq[8] = sleep ? clock_h : process;
  if (sleep)
    sq[10] = (U)pause;
  memcpy((void *)(r->tx + 2048 + 128 * (seq & 15)), sq, sizeof sq);
}
static int verify(struct ring *r, U seq, U count, U cookie, U sleepers) {
  if (load(r->rx + 64) != seq + count || load(r->rx + 128) != seq + count)
    return 1;
  for (U i = 0; i < count; i++) {
    U cq[16], expected[16] = {cookie + i,  0, 0,       i < sleepers ? 0 : pid,
                              seq + i + 1, 0, r->epoch};
    memcpy(cq, (void *)(r->rx + 2048 + 128 * ((seq + i) & 15)), sizeof cq);
    if (memcmp(cq, expected, sizeof cq))
      return 2;
  }
  return 0;
}
static U run(U index) {
  U tid = gettid();
  if (tid < 2 || tid > 3)
    return 50;
  const U *b = (void *)(0x80000 + (tid - 2) * 12 * 4096 + 8 * 4096);
  struct ring r = {b[5], load(b[5] + 40), b[6], load(b[5] + 264), b[4]};
  if (!r.epoch || load(r.rx + 24) != r.epoch || b[2] != tid ||
      ((load(r.rx + 8) >> 32) & 255) != 4)
    return 51;
  U s = load(r.rx + 64);
  // Neither a bad endpoint nor an invalid epoch may advance the
  // cursors. The tagged direct-call grant is not a B2 binding.
  fill(&r, s, 91, 0);
  U *sq = (void *)(r.tx + 2048 + 128 * (s & 15));
  sq[0] = 0;
  if (invoke(&r, 0x510, r.epoch, s, 1, -3, 0, s))
    return 64;
  sq[0] = 0x49;
  if (invoke(&r, 0x510, r.epoch, s, 1, 0, 1, s + 1))
    return 65;
  U denied[16] = {91, 0, 13, 0, s + 1, 0, r.epoch};
  if (load(r.rx + 128) != s + 1 ||
      memcmp((void *)(r.rx + 2048 + 128 * (s & 15)), denied, sizeof denied) ||
      invoke(&r, 0x511, r.epoch, s + 1, 0, 0, s + 1, s + 1))
    return 66;
  ++s;
  for (U round = 1; round <= 8; round++) {
    U base = round * 100;
    for (U i = 0; i < 16; i++)
      fill(&r, s + i, base + i, 0);
    if (invoke(&r, 0x510, r.epoch + 1, s, 16, -6, 0, 0))
      return 52;
    if (invoke(&r, 0x510, r.epoch, s, 16, 0, 16, s + 16))
      return 53;
    if (verify(&r, s, 16, base, 0))
      return 54;
    full[index] = round;
    while (full[1 - index] < round) {
    }
    fill(&r, s + 16, base + 16, 0);
    if (invoke(&r, 0x510, r.epoch, s + 16, 1, -11, 0, s + 16) ||
        invoke(&r, 0x511, r.epoch, s + 17, 0, -8, 0, 0) ||
        verify(&r, s, 16, base, 0))
      return 55;
    if (invoke(&r, 0x511, r.epoch, s + 5, 0, 0, s + 5, s + 16) ||
        invoke(&r, 0x511, r.epoch, s + 5, 0, 0, s + 5, s + 16))
      return 56;
    for (U i = 0; i < 8; i++)
      fill(&r, s + 16 + i, base + 16 + i, 0);
    if (invoke(&r, 0x510, r.epoch, s + 16, 8, -11, 5, s + 21) ||
        verify(&r, s + 5, 16, base + 5, 0) || load(r.rx + 72) != s + 5)
      return 57;
    if (invoke(&r, 0x511, r.epoch, s + 21, 0, 0, s + 21, s + 21))
      return 58;
    fill(&r, s + 22, base + 21, 0);
    if (invoke(&r, 0x510, r.epoch, s + 21, 3, -10, 1, s + 22))
      return 59;
    fill(&r, s + 22, base + 22, 0);
    if (invoke(&r, 0x510, r.epoch, s + 22, 2, 0, 2, s + 24) ||
        verify(&r, s + 21, 3, base + 21, 0) ||
        invoke(&r, 0x511, r.epoch, s + 24, 0, 0, s + 24, s + 24))
      return 60;
    s += 24;
  }
  for (U i = 0; i < 16; i++)
    fill(&r, s + i, 900 + i, i < 2);
  if (invoke(&r, 0x510, r.epoch, s, 16, 0, 16, s + 16))
    return 61;
  if (verify(&r, s, 16, 900, 2))
    return 62;
  if (invoke(&r, 0x511, r.epoch, s + 16, 0, 0, s + 16, s + 16))
    return 63;
  return 0;
}
static void *worker(void *arg) {
  U index = (U)arg;
  U result = run(index);
  full[index] = ~0UL;
  if (result)
    _exit(result);
  return NULL;
}
int main(void) {
  process = handle("unix.process");
  clock_h = handle("unix.clock");
  pid = getpid();
  if (!process || !clock_h || !pid)
    return 41;
  pthread_t t[2];
  for (U i = 0; i < 2; i++)
    if (pthread_create(t + i, NULL, worker, (void *)i))
      return 42;
  for (U i = 0; i < 2; i++)
    if (pthread_join(t[i], NULL))
      return 43;
  static const char msg[] =
      "native batch pairs=2 rounds=8 depth=16 verified=418 waits=4 denied=2\n";
  return write(1, msg, sizeof msg - 1) != sizeof msg - 1;
}
