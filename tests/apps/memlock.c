// Dynamic host and Glenda control for page lock accounting and lifetime.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr)                                                            \
  do {                                                                         \
    if (!(expr)) {                                                             \
      fprintf(stderr, "memlock:%d %s errno=%d\n", __LINE__, #expr, errno);     \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
#define FAILS(expr, err)                                                       \
  do {                                                                         \
    errno = 0;                                                                 \
    CHECK((expr) == -1 && errno == (err));                                     \
  } while (0)
enum { PAGE = 4096 };

static long locked(void) {
  // stdio can mmap its own buffer after MCL_FUTURE, altering the value
  // under observation. Read the live status through a stack buffer.
  char buf[4096];
  int fd = open("/proc/self/status", O_RDONLY);
  CHECK(fd >= 0);
  ssize_t got = read(fd, buf, sizeof(buf) - 1);
  CHECK(got > 0 && close(fd) == 0);
  buf[got] = 0;
  const char *field = strstr(buf, "VmLck:");
  CHECK(field);
  long n = strtol(field + 6, NULL, 10);
  CHECK(n >= 0 && !(n % 4));
  return n / 4;
}

static unsigned char *area(size_t count, int extra) {
  return mmap(NULL, count * PAGE, PROT_READ | PROT_WRITE,
              MAP_PRIVATE | MAP_ANONYMOUS | extra, -1, 0);
}

static void *worker_fork(void *unused) {
  (void)unused;
  struct rlimit lim;
  char link[32];
  ssize_t n = readlink("/proc/self", link, sizeof(link) - 1);
  CHECK(n > 0 && (size_t)n < sizeof(link));
  link[n] = 0;
  CHECK(atoi(link) == getpid() && getpid() != syscall(SYS_gettid));
  CHECK(getrlimit(RLIMIT_MEMLOCK, &lim) == 0 && lim.rlim_cur >= PAGE * 3);
  lim.rlim_cur = PAGE * 3;
  CHECK(setrlimit(RLIMIT_MEMLOCK, &lim) == 0 && locked() == 1);
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    struct rlimit copied;
    _exit(getrlimit(RLIMIT_MEMLOCK, &copied) == 0 &&
                  copied.rlim_cur == lim.rlim_cur &&
                  copied.rlim_max == lim.rlim_max && locked() == 0
              ? 42 : 1);
  }
  int status = 0;
  CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
        WEXITSTATUS(status) == 42);
  return NULL;
}

int main(void) {
  CHECK(sysconf(_SC_PAGESIZE) == PAGE);
  CHECK(munlockall() == 0 && locked() == 0);
  unsigned char *p = area(8, 0);
  CHECK(p != MAP_FAILED);
  p[0] = 123;
  CHECK(mlock(p + 1, PAGE) == 0 && locked() == 2);
  CHECK(mlock(p, PAGE * 3) == 0 && locked() == 3);
  CHECK(mlock(p + PAGE, PAGE) == 0 && locked() == 3);
  FAILS(madvise(p, PAGE, MADV_DONTNEED), EINVAL);
  FAILS(madvise(p, PAGE, MADV_FREE), EINVAL);
  FAILS(msync(p, PAGE, MS_INVALIDATE), EBUSY);
  CHECK(p[0] == 123);
  CHECK(munlock(p + PAGE + 3, 7) == 0 && locked() == 2);
  CHECK(madvise(p + PAGE, PAGE, MADV_DONTNEED) == 0);
  CHECK(munmap(p + PAGE * 2, PAGE) == 0 && locked() == 1);
  FAILS(mlock(p + PAGE * 2, PAGE), ENOMEM);
  CHECK(locked() == 1);
  CHECK(mmap(p, PAGE, PROT_READ | PROT_WRITE,
             MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0) == p);
  CHECK(locked() == 0);
  FAILS(syscall(SYS_mlock2, p, PAGE, 2), EINVAL);
  CHECK(syscall(SYS_mlock2, p, PAGE, 1) == 0 && locked() == 1);
  p[0] = 44;
  struct rlimit saved, seen;
  pthread_t worker;
  pthread_attr_t attr;
  // A cached default glibc stack alone can exceed RLIMIT_MEMLOCK when
  // the later MCL_CURRENT check includes the entire address space.
  CHECK(pthread_attr_init(&attr) == 0);
  CHECK(pthread_attr_setstacksize(&attr, 128 * 1024) == 0);
  CHECK(getrlimit(RLIMIT_MEMLOCK, &saved) == 0);
  CHECK(pthread_create(&worker, &attr, worker_fork, NULL) == 0);
  CHECK(pthread_attr_destroy(&attr) == 0);
  CHECK(pthread_join(worker, NULL) == 0);
  CHECK(getrlimit(RLIMIT_MEMLOCK, &seen) == 0 && seen.rlim_cur == PAGE * 3);
  CHECK(setrlimit(RLIMIT_MEMLOCK, &saved) == 0 && locked() == 1);
  CHECK(munlockall() == 0 && locked() == 0);
  FAILS(mlockall(0), EINVAL);
  FAILS(mlockall(4), EINVAL);
  CHECK(mlockall(MCL_FUTURE) == 0);
  unsigned char *q = area(2, 0);
  CHECK(q != MAP_FAILED);
  long current = locked();
  if (current != 2)
    fprintf(stderr, "future page count %ld\n", current);
  CHECK(current == 2);
  q[0] = 91;
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    CHECK(locked() == 0 && q[0] == 91);
    CHECK(area(1, 0) != MAP_FAILED && locked() == 0);
    _exit(23);
  }
  int status = 0;
  CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
        WEXITSTATUS(status) == 23);
  CHECK(locked() == 2);
  CHECK(munlockall() == 0 && munmap(q, 2 * PAGE) == 0);
  CHECK(munmap(p, 8 * PAGE) == 0);
  p = area(2, MAP_LOCKED);
  CHECK(p != MAP_FAILED && locked() == 2);
  p[0] = 79;
  q = mremap(p, 2 * PAGE, 4 * PAGE, MREMAP_MAYMOVE);
  CHECK(q != MAP_FAILED && q[0] == 79 && locked() == 4);
  CHECK(mremap(q, 4 * PAGE, PAGE, 0) == q && locked() == 1);
  CHECK(munmap(q, PAGE) == 0 && locked() == 0);
  CHECK(mlockall(MCL_CURRENT) == 0 && locked() > 0);
  long prior = locked();
  p = area(3, 0);
  CHECK(p != MAP_FAILED && prior == locked());
  CHECK(munlockall() == 0 && locked() == 0);
  if (geteuid() == 0)
    CHECK(setuid(65534) == 0);
  struct rlimit limit = {PAGE, PAGE};
  CHECK(setrlimit(RLIMIT_MEMLOCK, &limit) == 0);
  CHECK(mlock(p, PAGE) == 0 && locked() == 1);
  FAILS(mlock(p, 2 * PAGE), ENOMEM);
  CHECK(locked() == 1 && munlockall() == 0);
  FAILS(mlockall(MCL_CURRENT), ENOMEM);
  CHECK(mlockall(MCL_FUTURE) == 0);
  errno = 0;
  CHECK(area(2, 0) == MAP_FAILED && errno == EAGAIN);
  CHECK(munlockall() == 0);
  limit.rlim_cur = 0;
  CHECK(setrlimit(RLIMIT_MEMLOCK, &limit) == 0);
  FAILS(mlock(p, PAGE), EPERM);
  CHECK(munmap(p, PAGE * 3) == 0);
  puts("MLOCK_PASS");
  return 0;
}
