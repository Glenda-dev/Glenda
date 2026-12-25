#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#define CHECK(c)                                                               \
  do {                                                                         \
    if (!(c)) {                                                                \
      perror(#c);                                                              \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
static uint64_t now(void) {
  struct timespec ts;
  CHECK(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
  return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static void run(int kind) {
  const char *lib = "/usr/lib/libapk.so.3.0.0";
  struct stat st;
  if (kind == 2) {
    CHECK(stat("/usr/lib/libmissing-example.so", &st) == -1 && errno == ENOENT);
  } else if (kind == 3) {
    int fd = openat(AT_FDCWD, lib, O_RDONLY | O_CLOEXEC);
    CHECK(fd >= 0 && close(fd) == 0);
  } else {
    const char *name = kind == 0   ? "/bin/sh"
                       : kind == 1 ? lib
                                   : "/usr/lib/engines-3/libmissing-example.so";
    if (kind == 4)
      CHECK(stat(name, &st) == -1 && errno == ENOENT);
    else
      CHECK(stat(name, &st) == 0 && S_ISREG(st.st_mode) && st.st_size > 0);
  }
}
static void check_changes(void) {
  const char *dir = "/leaf-private", *name = "/leaf-private/library";
  struct stat st;
  CHECK(mkdir(dir, 0700) == 0);
  CHECK(stat(name, &st) == -1 && errno == ENOENT);
  int fd = open(name, O_CREAT | O_EXCL | O_WRONLY, 0644);
  CHECK(fd >= 0 && write(fd, "a", 1) == 1 && close(fd) == 0);
  CHECK(stat(name, &st) == 0 && st.st_size == 1);
  pid_t pid = fork();
  CHECK(pid >= 0);
  if (!pid) {
    CHECK(setuid(1234) == 0);
    CHECK(stat(name, &st) == -1 && errno == EACCES);
    CHECK(open(name, O_RDONLY) == -1 && errno == EACCES);
    _exit(0);
  }
  int status;
  CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) &&
        !WEXITSTATUS(status));
  CHECK(unlink(name) == 0);
  CHECK(stat(name, &st) == -1 && errno == ENOENT);
  fd = open(name, O_CREAT | O_EXCL | O_WRONLY, 0600);
  CHECK(fd >= 0 && write(fd, "bb", 2) == 2 && close(fd) == 0);
  CHECK(stat(name, &st) == 0 && st.st_size == 2 && (st.st_mode & 0777) == 0600);
  CHECK(unlink(name) == 0 && rmdir(dir) == 0);
}
int main(void) {
  for (int kind = 0; kind < 5; kind++) {
    run(kind);
    for (int t = 0; t < 5; t++) {
      uint64_t start = now();
      for (int i = 0; i < 120; i++)
        run(kind);
      printf("PATH_SAMPLE %d %d %llu\n", kind, t,
             (unsigned long long)(now() - start));
    }
  }
  check_changes();
  puts("GLENDA_PATH_PASS");
  return 0;
}
