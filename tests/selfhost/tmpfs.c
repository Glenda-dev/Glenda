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

static int dir;
static char names[1024][9];
static unsigned cursor;
static void create(const char *name) {
  int fd = openat(dir, name, O_CREAT | O_EXCL | O_WRONLY, 0600);
  CHECK(fd >= 0 && close(fd) == 0);
}

static void run(int kind) {
  struct stat st;
  if (kind == 0) {
    CHECK(stat("/usr/lib/libapk.so.3.0.0", &st) == 0 && S_ISREG(st.st_mode));
  } else if (kind == 1) {
    CHECK(stat("/run/meta/first", &st) == 0 && S_ISREG(st.st_mode));
  } else if (kind == 2) {
    CHECK(stat("/run/meta/absent", &st) == -1 && errno == ENOENT);
  } else if (kind == 3 || kind == 7) {
    create("scratch");
    CHECK(unlinkat(dir, "scratch", 0) == 0);
  } else if (kind == 4) {
    CHECK(fstatat(dir, "file1023", &st, 0) == 0 && S_ISREG(st.st_mode));
  } else if (kind == 5) {
    CHECK(fstatat(dir, "file1024", &st, 0) == -1 && errno == ENOENT);
  } else if (kind == 6) {
    int fd = openat(dir, "file1023", O_RDONLY | O_CLOEXEC);
    CHECK(fd >= 0 && close(fd) == 0);
  } else if (kind == 9) {
    // Odd stride samples the whole directory, without formatting in the timer.
    cursor = (cursor + 541) & 1023;
    CHECK(fstatat(dir, names[cursor], &st, 0) == 0 && S_ISREG(st.st_mode));
  } else {
    CHECK(renameat(dir, "file1023", dir, "moved") == 0);
    CHECK(renameat(dir, "moved", dir, "file1023") == 0);
  }
}
static void check_changes(void) {
  struct stat st, other;
  const char *name = "/run/meta/first";
  CHECK(stat(name, &st) == 0);
  pid_t pid = fork();
  CHECK(pid >= 0);
  if (!pid) {
    CHECK(setuid(1234) == 0);
    CHECK(stat(name, &other) == -1 && errno == EACCES);
    CHECK(open(name, O_RDONLY) == -1 && errno == EACCES);
    _exit(0);
  }
  int status;
  CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) &&
        WEXITSTATUS(status) == 0);
  int held = open(name, O_RDWR);
  CHECK(held >= 0 && write(held, "x", 1) == 1);
  CHECK(linkat(dir, "first", dir, "alias", 0) == 0);
  CHECK(fstatat(dir, "alias", &other, 0) == 0 && other.st_ino == st.st_ino &&
        other.st_nlink == 2);
  CHECK(unlink(name) == 0);
  CHECK(stat(name, &other) == -1 && errno == ENOENT);
  create("first");
  CHECK(stat(name, &other) == 0 && other.st_ino != st.st_ino);
  CHECK(renameat(dir, "first", dir, "alias") == 0);
  CHECK(stat(name, &other) == -1 && errno == ENOENT);
  CHECK(fstatat(dir, "alias", &other, 0) == 0 && other.st_ino != st.st_ino &&
        other.st_size == 0);
  CHECK(fstat(held, &other) == 0 && other.st_size == 1 && other.st_nlink == 0);
  CHECK(close(held) == 0 && unlinkat(dir, "alias", 0) == 0);
}
int main(void) {
  CHECK(mkdir("/run/meta", 0700) == 0);
  dir = open("/run/meta", O_DIRECTORY | O_RDONLY);
  CHECK(dir >= 0);
  create("first");
  for (int kind = 0; kind < 10; kind++) {
    if (kind == 4) {
      for (int i = 0; i < 1024; i++) {
        snprintf(names[i], sizeof names[i], "file%04d", i);
        create(names[i]);
      }
    }
    run(kind);
    for (int t = 0; t < 5; t++) {
      uint64_t start = now();
      for (int i = 0; i < 120; i++)
        run(kind);
      printf("TMPFS_SAMPLE %d %d %llu\n", kind, t,
             (unsigned long long)(now() - start));
    }
  }
  check_changes();
  for (int i = 0; i < 1024; i++) {
    CHECK(unlinkat(dir, names[i], 0) == 0);
  }
  CHECK(close(dir) == 0 && rmdir("/run/meta") == 0);
  puts("GLENDA_TMPFS_PASS");
  return 0;
}
