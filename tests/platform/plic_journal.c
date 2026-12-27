// A single user CPU makes each progress marker a separate service turn.
// Other CPUs remain available to complete the reserved block requests.
#define _GNU_SOURCE
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

static atomic_int state;
static unsigned long affinity = 2;
static const char payload[] = "journal-data";

#ifdef FIXED_WORK
#include <stdint.h>
static pthread_barrier_t start;
static uint64_t answer;

static void meet(void) {
  int r = pthread_barrier_wait(&start);
  if (r != 0 && r != PTHREAD_BARRIER_SERIAL_THREAD)
    _exit(10);
}

static void *compute(void *unused) {
  (void)unused;
  unsigned long mask = 8;
  if (syscall(SYS_sched_setaffinity, 0, sizeof mask, &mask))
    _exit(11);
  meet();
  uint64_t x = 1;
  // Fixed dependency chain with no system calls or output during the loop.
  for (unsigned i = 0; i < (1u << 25); i++) {
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
  }
  answer = x;
  return NULL;
}
#endif

static void *issue(void *unused) {
  (void)unused;
  if (syscall(SYS_sched_setaffinity, 0, sizeof affinity, &affinity))
    _exit(3);
  int fd = open("/journal-probe", O_CREAT | O_EXCL | O_RDWR, 0600);
  if (fd < 0 || write(fd, payload, sizeof payload) != sizeof payload || close(fd))
    _exit(4);
#ifdef FIXED_WORK
  meet();
#endif
  atomic_store(&state, 1);
  if (syscall(SYS_sync))
    _exit(5);
  atomic_store(&state, 2);
  return NULL;
}

int main(void) {
  pthread_t child;
#ifdef FIXED_WORK
  pthread_t worker;
  if (pthread_barrier_init(&start, NULL, 2))
    return 12;
#endif
  if (syscall(SYS_sched_setaffinity, 0, sizeof affinity, &affinity) ||
      pthread_create(&child, NULL, issue, NULL))
    return 1;
#ifdef FIXED_WORK
  if (pthread_create(&worker, NULL, compute, NULL))
    return 13;
  // Bound progress calls even if the guest scheduler stops delivering work.
  for (unsigned i = 0; i < 256 && atomic_load(&state) != 2; ++i)
    sched_yield();
  if (atomic_load(&state) != 2 || pthread_join(worker, NULL) ||
      answer != UINT64_C(0xd7ca722300d25841) || pthread_barrier_destroy(&start))
    return 14;
  static const char done[] = "TEST_JOURNAL_COMPUTE rounds=33554432 result=d7ca722300d25841\n";
  if (write(1, done, sizeof done - 1) != sizeof done - 1)
    return 15;
#else
  while (!atomic_load(&state))
    sched_yield();
  static const char peer[] = "TEST_JOURNAL_PEER\n";
  if (write(1, peer, sizeof peer - 1) != sizeof peer - 1)
    return 2;
#endif
#ifdef CANCEL
  syscall(SYS_exit_group, 0);
  return 6;
#else
#ifdef DEPENDENT
  int fd = open("/journal-probe", O_RDONLY);
  char buf[sizeof payload];
  if (fd < 0 || read(fd, buf, sizeof buf) != sizeof buf ||
      memcmp(buf, payload, sizeof buf) || close(fd))
    return 7;
#endif
#if defined(MEASURE_WRITE) && !defined(FIXED_WORK)
  // Keep the issuer on CPU 1. On a different CPU perform independent
  // user work without sending syscalls to the serialized service.
  unsigned long separate = 4;
  if (syscall(SYS_sched_setaffinity, 0, sizeof separate, &separate))
    return 9;
  volatile unsigned long value = 1;
  while (atomic_load(&state) == 1)
    value = value * 33 + 1;
#elif !defined(FIXED_WORK)
  while (atomic_load(&state) == 1)
    sched_yield();
#endif
  if (pthread_join(child, NULL))
    return 8;
  static const char ok[] = "TEST_JOURNAL_OK\n";
  return write(1, ok, sizeof ok - 1) != sizeof ok - 1;
#endif
}
