// Per-SQE authorization on one thread's Native ring. Only the approved
// launch policy can supply the second grant. No API changes to musl.
#define _GNU_SOURCE
#include <pthread.h>
#include <string.h>
#include <unistd.h>
typedef unsigned long U;
extern void glenda_invoke(U, U, U, U, U, U, U *);
static U sys_process, sys_clock, pid;
static U handle(const char *name) {
  const U *boot = (void *)0x50000;
  const U *cap = boot + 8 + (unsigned)boot[6] + 2 * (boot[6] >> 32);
  for (U i = 0; i < boot[7]; i++, cap += 3)
    if (cap[0] >> 32 == strlen(name) &&
        !memcmp((char *)boot + (unsigned)cap[0], name, strlen(name)))
      return cap[2];
  return 0;
}
static U load(U p) {
  return __c11_atomic_load((_Atomic U *)p, __ATOMIC_ACQUIRE);
}
static int invoke(U self, U method, U epoch, U seq, U count, long status, U n,
                  U end) {
  U ret[3] = {};
  __atomic_thread_fence(__ATOMIC_RELEASE);
  glenda_invoke(self, method, epoch, seq, count, 0, ret);
  __atomic_thread_fence(__ATOMIC_ACQUIRE);
  return (long)ret[0] != status || ret[1] != n || ret[2] != end;
}
static U run(U round) {
  const U *b = (void *)(0x80000 + 8 * 4096);
  if (b[2] != (U)gettid() || b[6] != round)
    return 51;
  U rx = b[5], tx = load(rx + 40), epoch = b[6], self = load(rx + 264),
    s = load(rx + 64);
  if (rx != 0x80000 || tx != rx + 4 * 4096 || load(rx + 24) != epoch ||
      load(rx + 128) != s || load(rx + 72) != s)
    return 52;
  const U secondary = 0x4a;
  U probe[16] = {secondary, 81};
  probe[5] = 1 + (12UL << 32);
  probe[8] = sys_process;
  memcpy((void *)(tx + 2048 + 128 * (s & 15)), probe, sizeof probe);
  if (invoke(self, 0x510, epoch == 1 ? 2 : epoch - 1, s, 1, -6, 0, 0))
    return 53;
#ifdef NO_GRANT
  if (invoke(self, 0x510, epoch, s, 1, -3, 0, s) || load(rx + 64) != s ||
      load(rx + 128) != s)
    return 54;
#else
  static const U pause[2] = {0, 10000000};
  // The blocked sleep and subsequent primary operation precede the three
  // independent submissions. Only the identity query is authorized there.
  for (U i = 0; i < 16; i++) {
    int second = i >= 2 && i <= 4;
    U sq[16] = {second ? secondary : b[4], 81 + i};
    int sleep = i == 0 || i == 3;
    sq[5] = sleep ? 3 + (36UL << 32) : 1 + (12UL << 32);
    sq[8] = sleep ? sys_clock : sys_process;
    if (sleep)
      sq[10] = (U)pause;
    if (i == 4)
      sq[9] = 1;
    memcpy((void *)(tx + 2048 + 128 * ((s + i) & 15)), sq, sizeof sq);
  }
  if (invoke(self, 0x510, epoch, s, 16, 0, 16, s + 16))
    return 55;
  if (load(rx + 128) != s + 16 || load(rx + 64) != s + 16)
    return 56;
  for (U j = 0; j < 16; j++) {
    U i = j < 3 ? j + 2 : j < 5 ? j - 3 : j;
    int denied = i == 3 || i == 4;
    U expect[16] = {
        81 + i, 0,    denied ? 13 : 0, i && !denied ? pid : 0, s + j + 1,
        0,      epoch};
    if (memcmp((void *)(rx + 2048 + 128 * ((s + j) & 15)), expect,
               sizeof expect))
      return 60 + j;
  }
  if (invoke(self, 0x511, epoch, s + 16, 0, 0, s + 16, s + 16))
    return 57;
#endif
  return 0;
}
static void *worker(void *arg) {
  U status = run((U)arg);
  if (status)
    _exit(status);
  return NULL;
}
int main(void) {
  sys_process = handle("unix.process");
  sys_clock = handle("unix.clock");
  pid = getpid();
  if (!sys_process || !sys_clock || !pid)
    return 42;
  for (U epoch = 1; epoch <= 4; epoch++) {
    pthread_t t;
    if (pthread_create(&t, NULL, worker, (void *)epoch) ||
        pthread_join(t, NULL))
      return 43;
  }
#ifdef NO_GRANT
  static const char msg[] = "native route unbound=4 unchanged=4\n";
#else
  static const char msg[] =
      "native route epochs=4 verified=64 bypass=4 denied=8\n";
#endif
  return write(1, msg, sizeof msg - 1) != sizeof msg - 1;
}
