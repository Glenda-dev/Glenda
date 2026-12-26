#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x)) {                                                                \
      dprintf(2, "check failed at %d errno=%d\n", __LINE__, errno);            \
      _exit(1);                                                                \
    }                                                                          \
  } while (0)
static void alarmed(int sig) { (void)sig; }

static void check_comm(const char *name) {
  char text[32] = {0}, got[16] = {0};
  CHECK(prctl(PR_GET_NAME, got, 0, 0, 0) == 0 && strcmp(got, name) == 0);
  int fd = open("/proc/self/comm", O_RDONLY);
  size_t n = strlen(name);
  CHECK(fd >= 0 && read(fd, text, sizeof text) == (ssize_t)n + 1 &&
        close(fd) == 0);
  CHECK(!memcmp(name, text, n) && text[n] == '\n');
}

static void process(void) {
  char *page = mmap(NULL, 8192, PROT_READ | PROT_WRITE,
                    MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK(page != MAP_FAILED && mprotect(page + 4096, 4096, PROT_NONE) == 0);
  strcpy(page + 4092, "pid");
  CHECK(!prctl(PR_SET_NAME, page + 4092, 0, 0, 0));
  check_comm("pid");
  CHECK(!munmap(page, 8192));
  CHECK(prctl(PR_SET_NAME, "1234567890123456", 0, 0, 0) == 0);
  check_comm("123456789012345");
  int old = getpriority(PRIO_PROCESS, 0);
  CHECK(old == 0);
  CHECK(setpriority(PRIO_PROCESS, 0, 5) == 0 &&
        getpriority(PRIO_PROCESS, getpid()) == 5);
  uint64_t attr[7] = {0};
  CHECK(syscall(SYS_sched_getattr, 0, attr, sizeof attr, 0) == 0 &&
        attr[2] == 5);
  CHECK(getpriority(4, 0) == -1 && errno == EINVAL);
  CHECK(getpriority(PRIO_PROCESS, INT32_MAX) == -1 && errno == ESRCH);
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    check_comm("123456789012345");
    CHECK(!prctl(PR_SET_NAME, "child", 0, 0, 0));
    CHECK(getpriority(PRIO_PROCESS, 0) == 5);
    CHECK(!setuid(1234));
    CHECK(setpriority(PRIO_PROCESS, 0, 2) == -1 && errno == EACCES);
    CHECK(setpriority(PRIO_PROCESS, getppid(), 19) == -1 && errno == EPERM);
    CHECK(!setpriority(PRIO_PROCESS, 0, 12));
    _exit(0);
  }
  int status;
  CHECK(waitpid(child, &status, 0) == child && status == 0);
  check_comm("123456789012345");
  CHECK(getpriority(PRIO_PROCESS, 0) == 5);
  CHECK(!setpriority(PRIO_PROCESS, 0, -3) &&
        getpriority(PRIO_PROCESS, 0) == -3);
  CHECK(!setpriority(PRIO_PROCESS, 0, old));
  puts("PROC_NICE_PASS");
}

static void fifo(const char *path) {
  struct stat st;
  CHECK(mkfifo(path, 0600) == 0 && stat(path, &st) == 0 &&
        S_ISFIFO(st.st_mode));
  CHECK(open(path, O_WRONLY | O_NONBLOCK) == -1 && errno == ENXIO);
  int fd = open(path, O_RDONLY | O_NONBLOCK);
  struct pollfd pfd = {fd, POLLIN, 0};
  char buf[8];
  CHECK(fd >= 0 && read(fd, buf, sizeof buf) == 0 && poll(&pfd, 1, 0) == 0);
  int w = open(path, O_WRONLY | O_NONBLOCK);
  CHECK(w >= 0 && write(w, "one", 3) == 3 && close(w) == 0);
  CHECK(poll(&pfd, 1, 0) == 1 && pfd.revents == (POLLIN | POLLHUP));
  CHECK(read(fd, buf, sizeof buf) == 3 && !memcmp(buf, "one", 3) &&
        close(fd) == 0);
  struct sigaction sa = {.sa_handler = alarmed};
  CHECK(sigaction(SIGALRM, &sa, NULL) == 0);
  ualarm(100000, 0);
  CHECK(open(path, O_RDONLY) == -1 && errno == EINTR);
  CHECK(open(path, O_WRONLY | O_NONBLOCK) == -1 && errno == ENXIO);
  alarm(10);
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    usleep(100000);
    w = open(path, O_WRONLY);
    CHECK(w >= 0 && write(w, "two", 3) == 3 && close(w) == 0);
    _exit(0);
  }
  fd = open(path, O_RDONLY);
  CHECK(fd >= 0 && read(fd, buf, sizeof buf) == 3 && !memcmp(buf, "two", 3));
  int status;
  CHECK(waitpid(child, &status, 0) == child && !status);
  CHECK(!unlink(path) && read(fd, buf, 1) == 0 && close(fd) == 0);
  alarm(0);
  printf("FIFO_PASS %s\n", path);
}

int main(void) {
  process();
  fifo("/run/glenda.pipe");
  fifo("/tmp/glenda.pipe");
  fifo("/root/glenda.pipe");
  puts("POSIX_PASS");
  return 0;
}
