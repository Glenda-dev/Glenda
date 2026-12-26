#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>
#define CHECK(expr)                                                            \
  do {                                                                         \
    if (!(expr)) {                                                             \
      dprintf(2, "OFD failure line %d errno %d\n", __LINE__, errno);           \
      _exit(1);                                                                \
    }                                                                          \
  } while (0)

static void timeout_handler(int n) { (void)n; }
int main(void) {
  char path[] = "/tmp/ofd.XXXXXX";
  int first = mkstemp(path), second = open(path, O_RDWR), alias = dup(first);
  CHECK(first >= 0 && second >= 0 && alias >= 0 && !unlink(path));
  struct flock lock = {.l_type = F_WRLCK};
  CHECK(fcntl(first, F_OFD_SETLKW, &lock) == 0);
  CHECK(fcntl(second, F_OFD_SETLK, &lock) == -1 && errno == EAGAIN);
  CHECK(fcntl(first, F_SETLK, &lock) == -1 && errno == EAGAIN);
  CHECK(fcntl(second, F_OFD_GETLK, &lock) == 0 && lock.l_type == F_WRLCK &&
        lock.l_pid == -1);
  CHECK(fcntl(second, F_OFD_SETLK, &lock) == -1 && errno == EINVAL);
  lock.l_pid = 0;
  CHECK(!close(first));
  CHECK(fcntl(alias, F_OFD_GETLK, &lock) == 0 && lock.l_type == F_UNLCK);
  lock.l_type = F_WRLCK;
  int syncfd[2];
  CHECK(!pipe(syncfd));
  pid_t pid = fork();
  CHECK(pid >= 0);
  if (!pid) {
    struct sigaction sa = {.sa_handler = timeout_handler};
    CHECK(!close(alias) && !close(syncfd[0]) && !sigaction(SIGALRM, &sa, NULL));
    alarm(1);
    CHECK(fcntl(second, F_OFD_SETLKW, &lock) == -1 && errno == EINTR);
    CHECK(write(syncfd[1], "x", 1) == 1);
    alarm(5);
    CHECK(fcntl(second, F_OFD_SETLKW, &lock) == 0);
    _exit(0);
  }
  CHECK(!close(syncfd[1]));
  char ch;
  alarm(10);
  CHECK(read(syncfd[0], &ch, 1) == 1 && ch == 'x');
  CHECK(!close(alias));
  int status;
  CHECK(waitpid(pid, &status, 0) == pid && status == 0);
  CHECK(!close(second));
  puts("OFD_PASS");
}
