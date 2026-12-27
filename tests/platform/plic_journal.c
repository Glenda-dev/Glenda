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

static void *issue(void *unused) {
  (void)unused;
  if (syscall(SYS_sched_setaffinity, 0, sizeof affinity, &affinity))
    _exit(3);
  int fd = open("/journal-probe", O_CREAT | O_EXCL | O_RDWR, 0600);
  if (fd < 0 || write(fd, payload, sizeof payload) != sizeof payload || close(fd))
    _exit(4);
  atomic_store(&state, 1);
  if (syscall(SYS_sync))
    _exit(5);
  atomic_store(&state, 2);
  return NULL;
}

int main(void) {
  pthread_t child;
  if (syscall(SYS_sched_setaffinity, 0, sizeof affinity, &affinity) ||
      pthread_create(&child, NULL, issue, NULL))
    return 1;
  while (!atomic_load(&state))
    sched_yield();
  static const char peer[] = "TEST_JOURNAL_PEER\n";
  if (write(1, peer, sizeof peer - 1) != sizeof peer - 1)
    return 2;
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
  while (atomic_load(&state) == 1)
    sched_yield();
  if (pthread_join(child, NULL))
    return 8;
  static const char ok[] = "TEST_JOURNAL_OK\n";
  return write(1, ok, sizeof ok - 1) != sizeof ok - 1;
#endif
}
