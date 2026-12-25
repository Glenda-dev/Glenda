#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x)) {                                                                \
      fprintf(stderr, "splice check %d errno %d: %s\n", __LINE__, errno, #x);  \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
#define ERROR(x, e)                                                            \
  do {                                                                         \
    errno = 0;                                                                 \
    CHECK((x) == -1 && errno == (e));                                          \
  } while (0)
#define S(a, b, c, d, e, f)                                                    \
  syscall(SYS_splice, (long)(a), (long)(b), (long)(c), (long)(d), (long)(e),   \
          (long)(f))
#define MOVE(a, b, n) S(a, 0, b, 0, n, 0)
static char data[8192], buf[8192];
static volatile sig_atomic_t caught;
static void signal_pipe(int n) {
  if (n == SIGPIPE)
    caught++;
}
static void close2(int *p) { CHECK(!close(p[0]) && !close(p[1])); }
static void check_child(pid_t pid) {
  int s;
  CHECK(waitpid(pid, &s, 0) == pid && s == 0);
}
static void errors(int a, int b, int host) {
  int p[2];
  CHECK(!pipe2(p, O_NONBLOCK));
  off_t i = 0;
  CHECK(S(-1, 1, -1, 1, 0, -1) == 0);
  ERROR(S(-1, 0, -1, 0, 1, 16), EINVAL);
  ERROR(MOVE(-1, p[1], 1), EBADF);
  ERROR(MOVE(p[0], -1, 1), EBADF);
  // A hostile sign bit in either fd must not select the splice variant of
  // transfer.
  ERROR(syscall(SYS_copy_file_range, p[0], 0, b | (1L << 31), 0, 1, 0), EBADF);
  ERROR(syscall(SYS_copy_file_range, a | (1L << 31), 0, p[1], 0, 1, 0), EBADF);
  ERROR(MOVE(a, b, 1), EINVAL);
  ERROR(MOVE(p[1], b, 1), EBADF);
  ERROR(MOVE(a, p[0], 1), EBADF);
  ERROR(MOVE(p[0], p[1], 1), EINVAL);
  int w = dup(p[1]);
  CHECK(w >= 0);
  ERROR(MOVE(p[0], w, 1), EINVAL);
  CHECK(!close(w));
  ERROR(S(p[0], &i, b, 0, 1, 0), ESPIPE);
  ERROR(S(a, 0, p[1], &i, 1, 0), ESPIPE);
  ERROR(S(a, 1, p[1], 0, 1, 0), EFAULT);
  i = -1;
  ERROR(S(a, &i, p[1], 0, 1, 0), EINVAL);
  int app = open("dst", O_WRONLY | O_APPEND), r = open("src", O_RDONLY),
      path = open("src", O_PATH), wo = open("src", O_WRONLY);
  CHECK(app >= 0 && r >= 0 && path >= 0 && wo >= 0);
  ERROR(MOVE(p[0], app, 1), EINVAL);
  ERROR(MOVE(p[0], r, 1), EBADF);
  ERROR(MOVE(path, p[1], 1), EBADF);
  ERROR(MOVE(wo, p[1], 1), EBADF);
  CHECK(!close(app) && !close(r) && !close(path) && !close(wo));
  ERROR(MOVE(p[0], b, 3), EAGAIN);
  CHECK(write(p[1], "Z", 1) == 1);
  if (!host) {
    int s[2];
    CHECK(!socketpair(AF_UNIX, SOCK_STREAM, 0, s));
    ERROR(MOVE(p[0], s[1], 1), EINVAL);
    ERROR(MOVE(s[0], p[1], 1), EINVAL);
    close2(s);
    int dev = open("/dev/null", O_RDWR);
    CHECK(dev >= 0);
    ERROR(MOVE(p[0], dev, 1), EINVAL);
    CHECK(!close(dev));
  }
  CHECK(read(p[0], buf, 1) == 1 && buf[0] == 'Z');
  close2(p);
  puts("SPLICE_OK errors");
}
static void offsets(int a, int b) {
  int p[2], q[2];
  CHECK(!pipe(p) && !pipe(q));
  int f = dup(a), g = dup(b);
  CHECK(f >= 0 && g >= 0);
  off_t i = 7, j = 17;
  CHECK(S(a | (1L << 32), &i, p[1] | (1L << 40), 0, 5, (1L << 32) | 15) == 5 &&
        i == 12);
  CHECK(lseek(f, 0, SEEK_CUR) == 0);
  CHECK(MOVE(p[0], q[1], 11) == 5);
  CHECK(S(q[0], 0, b, &j, 8, 0) == 5 && j == 22 && lseek(g, 0, SEEK_CUR) == 0);
  CHECK(pread(b, buf, 5, 17) == 5 && !memcmp(buf, data + 7, 5));
  CHECK(MOVE(f, p[1], 6) == 6 && lseek(a, 0, SEEK_CUR) == 6);
  CHECK(MOVE(p[0], g, 3) == 3 && lseek(b, 0, SEEK_CUR) == 3);
  CHECK(read(p[0], buf, 3) == 3 && !memcmp(buf, data + 3, 3));
  CHECK(pread(b, buf, 3, 0) == 3 && !memcmp(buf, data, 3));
  i = sizeof data - 2;
  CHECK(S(a, &i, p[1], 0, 8, 1) == 2 && i == (off_t)sizeof data);
  CHECK(S(a, &i, p[1], 0, 8, 0) == 0);
  CHECK(!close(p[1]));
  CHECK(MOVE(p[0], b, 8) == 2 && MOVE(p[0], b, 1) == 0);
  CHECK(!close(p[0]) && !close(f) && !close(g));
  close2(q);
  puts("SPLICE_OK offsets");
}
static void fault(int a, int b) {
  int p[2];
  CHECK(!pipe(p));
  off_t *pos = mmap(NULL, 4096, PROT_READ | PROT_WRITE,
                    MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
  CHECK(pos != MAP_FAILED);
  *pos = 30;
  CHECK(!mprotect(pos, 4096, PROT_READ));
  ERROR(S(a, pos, p[1], 0, 4, 0), EFAULT);
  ERROR(S(p[0], 0, b, pos, 4, 0), EFAULT);
  CHECK(*pos == 30 && pread(b, buf, 4, 30) == 4 && !memcmp(buf, data + 30, 4));
  CHECK(!munmap(pos, 4096));
  close2(p);
  puts("SPLICE_OK fault");
}
static void blocking(int a, int b) {
  int p[2], q[2];
  CHECK(!pipe(p) && !pipe(q));
  ERROR(S(p[0], 0, b, 0, 1, 2), EAGAIN);
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    usleep(10000);
    _exit(write(p[1], "1", 1) == 1 ? 0 : 1);
  }
  off_t pos = 100;
  CHECK(S(p[0], 0, b, &pos, 1, 0) == 1 && pos == 101);
  check_child(child);
  CHECK(pread(b, buf, 1, 100) == 1 && buf[0] == '1');
  int filled = 0;
  while (1) {
    off_t i = 0;
    long n = S(a, &i, q[1], 0, sizeof data, 2);
    if (n < 0) {
      CHECK(errno == EAGAIN && i == 0);
      break;
    }
    CHECK(n > 0 && i == n);
    filled += n;
    CHECK(filled <= 1 << 20);
  }
  CHECK(filled >= 4096 && write(p[1], "xyz", 3) == 3);
  ERROR(S(p[0], 0, q[1], 0, 3, 2), EAGAIN);
  child = fork();
  CHECK(child >= 0);
  if (!child) {
    usleep(10000);
    _exit(read(q[0], buf, 4096) == 4096 ? 0 : 1);
  }
  CHECK(MOVE(p[0], q[1], 3) == 3);
  check_child(child);
  for (int n = filled - 4096; n > 0;) {
    int k = read(q[0], buf, n > 4096 ? 4096 : n);
    CHECK(k > 0);
    n -= k;
  }
  CHECK(read(q[0], buf, 3) == 3 && !memcmp(buf, "xyz", 3));
  close2(p);
  close2(q);
  puts("SPLICE_OK blocking");
}
static volatile sig_atomic_t interrupted;
static void handler(int n) {
  if (n == SIGUSR1)
    interrupted++;
}
static void cleanup(int b) {
  int p[2];
  CHECK(!pipe(p));
  struct sigaction action = {.sa_handler = handler};
  CHECK(!sigemptyset(&action.sa_mask) && !sigaction(SIGUSR1, &action, NULL));
  pid_t parent = getpid();
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    usleep(20000);
    if (kill(parent, SIGUSR1) < 0)
      _exit(2);
    usleep(20000);
    _exit(write(p[1], "!", 1) == 1 ? 0 : 1);
  }
  CHECK(!close(p[1]));
  off_t pos = 110;
  ERROR(S(p[0], 0, b, &pos, 1, 0), EINTR);
  CHECK(interrupted == 1 && pos == 110);
  CHECK(S(p[0], 0, b, &pos, 1, 0) == 1 && pos == 111);
  CHECK(pread(b, buf, 1, 110) == 1 && buf[0] == '!');
  CHECK(MOVE(p[0], b, 1) == 0);
  check_child(child);
  CHECK(!close(p[0]));
  for (int j = 0; j < 160; j++) {
    CHECK(!pipe(p));
    close2(p);
  }
  puts("SPLICE_OK cleanup");
}
static void mapped(int a, int b) {
  int p[2];
  CHECK(!pipe(p));
  CHECK(!ftruncate(b, 4096));
  char *src = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, a, 0);
  char *dst = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, b, 0);
  CHECK(src != MAP_FAILED && dst != MAP_FAILED);
  memcpy(src + 200, "shared", 6);
  off_t x = 200, y = 500;
  CHECK(S(a, &x, p[1], 0, 6, 0) == 6);
  CHECK(S(p[0], 0, b, &y, 6, 0) == 6 && !memcmp(dst + 500, "shared", 6));
  CHECK(!munmap(src, 4096) && !munmap(dst, 4096));
  close2(p);
  puts("SPLICE_OK mapped");
}
static void broken(int a) {
  int p[2], q[2];
  CHECK(!pipe(p) && !pipe(q));
  CHECK(!close(p[0]));
  CHECK(signal(SIGPIPE, signal_pipe) != SIG_ERR);
  off_t i = 0;
  ERROR(S(a, &i, p[1], 0, 1, 0), EPIPE);
  CHECK(i == 0 && caught == 1);
  CHECK(write(q[1], "Q", 1) == 1);
  ERROR(MOVE(q[0], p[1], 1), EPIPE);
  CHECK(caught == 2 && read(q[0], buf, 1) == 1 && buf[0] == 'Q');
  CHECK(!close(p[1]));
  close2(q);
  puts("SPLICE_OK broken");
}
int main(int argc, char **argv) {
  CHECK(argc == 2);
  if (!strcmp(argv[1], "legacy")) {
    ERROR(MOVE(-1, -1, 1), ENOSYS);
    puts("SPLICE_PASS");
    return 0;
  }
  int a = open("src", O_CREAT | O_EXCL | O_RDWR, 0600),
      b = open("dst", O_CREAT | O_EXCL | O_RDWR, 0600);
  CHECK(a >= 0 && b >= 0);
  for (size_t i = 0; i < sizeof data; i++)
    data[i] = (char)(i * 37 + i / 251);
  CHECK(pwrite(a, data, sizeof data, 0) == sizeof data);
  errors(a, b, !strcmp(argv[1], "host"));
  offsets(a, b);
  fault(a, b);
  blocking(a, b);
  cleanup(b);
  mapped(a, b);
  broken(a);
  CHECK(!close(a) && !close(b) && !unlink("src") && !unlink("dst"));
  puts("SPLICE_PASS");
  return 0;
}
