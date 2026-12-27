// Four independent Native callers. Compare one authorized endpoint per
// thread and alternating primary / identity-only endpoint on the same SQ.
#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
typedef unsigned long U;
enum { N = 4, WAVES = 4, BATCHES = 24, DEPTH = 16 };
extern void glenda_invoke(U, U, U, U, U, U, U *);
static U process, pid;
static struct __attribute__((aligned(128))) {
  _Atomic unsigned ready;
  U start[WAVES], end[WAVES];
} workers[N];
#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x))                                                                  \
      _exit(91);                                                               \
  } while (0)
static U handle(const char *name) {
  const U *boot = (void *)0x50000;
  const U *cap = boot + 8 + (unsigned)boot[6] + 2 * (boot[6] >> 32);
  for (U i = 0; i < boot[7]; i++, cap += 3)
    if (cap[0] >> 32 == strlen(name) &&
        !memcmp((char *)boot + (unsigned)cap[0], name, strlen(name)))
      return cap[2];
  return 0;
}
static U now(void) {
  struct timespec t;
  CHECK(!clock_gettime(CLOCK_MONOTONIC, &t));
  return (U)t.tv_sec * 1000000000 + t.tv_nsec;
}
static U load(U p) {
  return __c11_atomic_load((_Atomic U *)p, __ATOMIC_ACQUIRE);
}
static void invoke(U h, U op, U a, U b, U c, long status, U v, U end) {
  U r[3] = {};
  __atomic_thread_fence(__ATOMIC_RELEASE);
  glenda_invoke(h, op, a, b, c, 0, r);
  __atomic_thread_fence(__ATOMIC_ACQUIRE);
  CHECK((long)r[0] == status && r[1] == v && r[2] == end);
}
static void *worker(void *arg) {
  U lane = (U)arg, tid = gettid();
  CHECK(tid == lane + 2);
  const U *binding = (void *)(0x80000 + lane * 12 * 4096 + 8 * 4096);
  U rx = binding[5], tx = load(rx + 40), epoch = binding[6],
    self = load(rx + 264), notify = load(rx + 56);
  CHECK(binding[2] == tid && epoch == load(rx + 24) &&
        ((load(rx + 8) >> 32) & 255) == 4);
  for (unsigned wave = 0; wave < WAVES; wave++) {
    workers[lane].ready = wave + 1;
    for (unsigned i = 0; i < N; i++)
      while (workers[i].ready < wave + 1)
        sched_yield();
    workers[lane].start[wave] = now();
    U seq = load(rx + 64);
    CHECK(load(rx + 72) == seq && load(rx + 128) == seq);
    for (U round = 0; round < BATCHES; round++) {
      U cookie = 1 + DEPTH * (round + BATCHES * wave);
      for (U i = 0; i < DEPTH; i++) {
        U secondary = (wave == 1 || wave == 2) && (i & 1);
        U sq[16] = {secondary ? 0x4a : binding[4], cookie + i};
        sq[5] = 1 + (12UL << 32);
        sq[8] = process;
        memcpy((void *)(tx + 2048 + 128 * ((seq + i) & 15)), sq, 128);
      }
      invoke(self, 0x510, epoch, seq, DEPTH, 0, DEPTH, seq + DEPTH);
      CHECK(load(rx + 64) == seq + DEPTH && load(rx + 128) == seq + DEPTH);
      for (U i = 0; i < DEPTH; i++) {
        U expected[16] = {cookie + i, 0, 0, pid, seq + i + 1, 0, epoch};
        CHECK(!memcmp((void *)(rx + 2048 + 128 * ((seq + i) & 15)), expected,
                      128));
      }
      U peek[3];
      glenda_invoke(notify, 0x702, 0, 0, 0, 0, peek);
      CHECK(!peek[0] && peek[1] == 1 && peek[2]);
      invoke(notify, 0x703, peek[2], 1, 0, 0, 1, peek[2]);
      invoke(notify, 0x703, peek[2], 1, 0, -11, 0, 0);
      invoke(self, 0x512, epoch, cookie, 0, -6, 0, 0);
      invoke(self, 0x511, epoch, seq + 8, 0, 0, seq + 8, seq + DEPTH);
      CHECK(load(rx + 72) == seq + 8);
      invoke(self, 0x511, epoch, seq + DEPTH, 0, 0, seq + DEPTH, seq + DEPTH);
      seq += DEPTH;
      CHECK(load(rx + 72) == seq);
    }
    workers[lane].end[wave] = now();
  }
  return arg;
}
static unsigned append(char *p, U x) {
  unsigned n = x >= 10 ? append(p, x / 10) : 0;
  p[n] = '0' + x % 10;
  return n + 1;
}
int main(void) {
  process = handle("unix.process");
  pid = getpid();
  CHECK(process && pid);
  pthread_t threads[N];
  for (U i = 0; i < N; i++)
    CHECK(!pthread_create(threads + i, NULL, worker, (void *)i));
  for (U i = 0; i < N; i++) {
    void *out;
    CHECK(!pthread_join(threads[i], &out) && out == (void *)i);
  }
  for (U wave = 0; wave < WAVES; wave++) {
    char line[256] = "native queue";
    U n = strlen(line);
    line[n++] = ' ';
    n += append(line + n, wave);
    for (U i = 0; i < N; i++) {
      line[n++] = ' ';
      n += append(line + n, workers[i].start[wave]);
      line[n++] = ' ';
      n += append(line + n, workers[i].end[wave]);
    }
    line[n++] = '\n';
    CHECK(write(1, line, n) == (long)n);
  }
  static const char msg[] =
      "native queue verified=6144 stale=384 empty=384 joined=4\n";
  return write(1, msg, sizeof msg - 1) != sizeof msg - 1;
}
