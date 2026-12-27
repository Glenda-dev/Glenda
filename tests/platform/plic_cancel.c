// Run both tasks on the same user CPU. A clean flush continuation yields
// to the leader, which tears the group down before the issuer can resume.
#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <sys/syscall.h>
#include <unistd.h>

static atomic_int submitted;
static unsigned long affinity = 2;

static void *issue(void *unused) {
  (void)unused;
  if (syscall(SYS_sched_setaffinity, 0, sizeof affinity, &affinity))
    _exit(3);
  atomic_store(&submitted, 1);
  syscall(SYS_sync);
  atomic_store(&submitted, 2);
  return NULL;
}

int main(void) {
  pthread_t child;
  if (syscall(SYS_sched_setaffinity, 0, sizeof affinity, &affinity))
    return 1;
  if (pthread_create(&child, NULL, issue, NULL))
    return 2;
  while (atomic_load(&submitted) == 0)
    sched_yield();
  if (atomic_load(&submitted) != 1)
    return 4;
  static const char ok[] = "TEST_IO_EXIT_GROUP\n";
  if (write(1, ok, sizeof ok - 1) != sizeof ok - 1)
    return 5;
  syscall(SYS_exit_group, 0);
  return 6;
}
