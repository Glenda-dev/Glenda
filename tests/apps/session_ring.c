// Only a newly joined, anonymous, empty session in a disposable Glenda guest.
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

enum { GET_ID = 0, JOIN = 1, CLEAR = 7, READ = 11 };
#define SESSION (-3L)
#define CHECK(c)                                                               \
  do {                                                                         \
    if (!(c)) {                                                                \
      fprintf(stderr, "session_ring:%d: %s errno=%d\n", __LINE__, #c, errno);  \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
static long control(long cmd, long arg) {
  return syscall(SYS_keyctl, cmd, arg, 0L, 0L, 0L);
}
static void empty(long expected) {
  CHECK(expected > 0 && expected <= INT32_MAX);
  CHECK(control(GET_ID, SESSION) == expected);
  CHECK(control(GET_ID, (uint32_t)SESSION) == expected);
  CHECK(control(READ, SESSION) == 0);
  CHECK(control(CLEAR, SESSION) == 0);
  CHECK(control(READ, SESSION) == 0);
  CHECK(control(GET_ID, SESSION) == expected);
}
int main(int argc, char **argv) {
  CHECK((argc == 2 || argc == 3) && !strcmp(argv[1], "--private-guest"));
  if (argc == 3) {
    char *end;
    long original = strtol(argv[2], &end, 10);
    CHECK(*end == 0);
    empty(original);
    puts("SESSION_EXEC_PASS");
    long replacement = control(JOIN, 0);
    CHECK(replacement != original);
    empty(replacement);
    puts("SESSION_REJOIN_PASS");
    return 0;
  }
  long original = control(JOIN, 0);
  empty(original);
  errno = 0;
  CHECK(control(GET_ID, 0) == -1 && errno == ENOKEY);
  puts("SESSION_EMPTY_PASS");
  CHECK(fflush(stdout) == 0);
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    empty(original);
    puts("SESSION_FORK_PASS");
    CHECK(fflush(stdout) == 0);
    char buf[32];
    CHECK(snprintf(buf, sizeof buf, "%ld", original) > 0);
    execl("/session_ring", "session_ring", "--private-guest", buf,
          (char *)NULL);
    _exit(127);
  }
  int status;
  CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
        WEXITSTATUS(status) == 0);
  empty(original);
  puts("SESSION_PASS");
  return 0;
}
