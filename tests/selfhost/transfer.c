#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define OK(expr)                                                               \
  do {                                                                         \
    if (!(expr)) {                                                             \
      printf("TR_FAIL %d %d\n", __LINE__, errno);                              \
      _exit(1);                                                                \
    }                                                                          \
  } while (0)
#define BAD(expr, error)                                                       \
  do {                                                                         \
    errno = 0;                                                                 \
    OK((expr) == -1 && errno == (error));                                      \
  } while (0)
enum {
  N = 128,
  WIDTH = 32,
  SIZE = N * WIDTH,
  ROUNDS = 5,
  NONE = 0,
  LOCAL,
  OTHER,
  REFRESH
};
static int ready[2], ack[2];
static unsigned char expected[SIZE], actual[SIZE];
static uint64_t now(void) {
  struct timespec t;
  OK(!clock_gettime(CLOCK_MONOTONIC, &t));
  return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
static void fill(int round) {
  for (int i = 0; i < SIZE; i++)
    expected[i] = (unsigned char)(17 * i + 19 * (i / WIDTH) + 53 * round + 7);
}
static void negative(int fd) {
  int wo = open("transfer.data", O_WRONLY),
      ro = open("transfer.data", O_RDONLY);
  OK(wo >= 0 && ro >= 0);
  BAD(pread(wo, actual, 1, 0), EBADF);
  BAD(pwrite(ro, expected, 1, 0), EBADF);
  BAD(pread(-1, actual, 1, 0), EBADF);
  OK(pread(fd, actual, 1, SIZE) == 0);
  OK(pread(fd, actual, WIDTH, SIZE - 3) == 3 &&
     !memcmp(actual, expected + SIZE - 3, 3));
  OK(close(wo) == 0 && close(ro) == 0);
}
static void dirty(int fd) {
  unsigned char *v =
      mmap(NULL, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  OK(v != MAP_FAILED);
  int other = dup(fd);
  OK(other >= 0);
  for (int j = 0; j < 4; j++) {
    int pos = j % 2 ? SIZE - 1 : 0;
    v[pos] ^= 0x51;
    expected[pos] ^= 0x51;
    OK(pread(other, actual, SIZE, 0) == SIZE &&
       !memcmp(actual, expected, SIZE));
  }
  OK(close(other) == 0 && munmap(v, SIZE) == 0);
  puts("TR_OK dirty");
}
static void worker(int fd, int mode, unsigned char *inherited) {
  if (inherited)
    OK(!munmap(inherited, SIZE));
  unsigned char *v = NULL;
  if (mode == LOCAL) {
    v = mmap(NULL, SIZE, PROT_READ, MAP_SHARED, fd, 0);
    OK(v != MAP_FAILED);
  }
  negative(fd);
  int duplicate = dup(fd);
  OK(duplicate >= 0 && lseek(fd, 73, SEEK_SET) == 73);
  int kinds = mode == REFRESH ? 1 : 3;
  for (int k = 0; k < kinds; k++) {
    for (int round = -1; round < ROUNDS; round++) {
      memset(actual, 0, sizeof actual);
      if (mode == REFRESH)
        fill(round + 2);
      if (k == 1)
        OK(lseek(fd, 0, SEEK_SET) == 0);
      uint64_t start = now();
      for (int i = 0; i < N; i++) {
        int off = WIDTH * i;
        unsigned char *out = actual + off;
        int f = (i & 1) ? duplicate : fd;
        ssize_t got;
        if (mode == REFRESH)
          got = pwrite(f, expected + off, WIDTH, off);
        else if (k == 0)
          got = pread(f, out, WIDTH, off);
        else if (k == 1)
          got = read(f, out, WIDTH);
        else {
          struct iovec parts[2] = {{out, 7}, {out + 7, WIDTH - 7}};
          got = syscall(SYS_preadv, (long)f, parts, 2L, (long)off, 0L);
        }
        OK(got == WIDTH);
      }
      uint64_t finish = now();
      OK(finish > start);
      if (mode == REFRESH)
        OK(pread(fd, actual, SIZE, 0) == SIZE);
      OK(!memcmp(actual, expected, SIZE));
      if (v)
        OK(!memcmp(v, expected, SIZE));
      if (mode == REFRESH) {
        unsigned char token = round + 2;
        OK(write(ready[1], &token, 1) == 1 && read(ack[0], &token, 1) == 1 &&
           token == round + 2);
      }
      OK(lseek(fd, 0, SEEK_CUR) == (k == 1 ? SIZE : 73));
      if (k == 1)
        OK(lseek(fd, 73, SEEK_SET) == 73);
      if (round >= 0)
        printf("TR_TIME %d %d %d %llu\n",
               mode == REFRESH ? 9 : (mode - NONE) * 3 + k, round, N,
               (unsigned long long)(finish - start));
    }
  }
  if (v)
    OK(!munmap(v, SIZE));
  OK(!close(duplicate));
}
int main(void) {
  setvbuf(stdout, NULL, _IONBF, 0);
  int fd = open("transfer.data", O_CREAT | O_EXCL | O_RDWR, 0600);
  OK(fd >= 0);
  fill(0);
  OK(write(fd, expected, SIZE) == SIZE);
  dirty(fd);
  for (int mode = NONE; mode <= REFRESH; mode++) {
    unsigned char *v = NULL;
    if (mode >= OTHER) {
      v = mmap(NULL, SIZE, PROT_READ, MAP_SHARED, fd, 0);
      OK(v != MAP_FAILED && !memcmp(v, expected, SIZE));
    }
    if (mode == REFRESH)
      OK(!pipe(ready) && !pipe(ack));
    pid_t pid = fork();
    OK(pid >= 0);
    if (!pid) {
      if (mode == REFRESH)
        OK(!close(ready[0]) && !close(ack[1]));
      worker(fd, mode, v);
      OK(!close(fd));
      _exit(0);
    }
    if (mode == REFRESH) {
      OK(!close(ready[1]) && !close(ack[0]));
      for (int round = -1; round < ROUNDS; round++) {
        unsigned char token = 0;
        OK(read(ready[0], &token, 1) == 1 && token == round + 2);
        fill(token);
        OK(!memcmp(v, expected, SIZE));
        OK(write(ack[1], &token, 1) == 1);
      }
      OK(!close(ready[0]) && !close(ack[1]));
    }
    int status;
    OK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) &&
       WEXITSTATUS(status) == 0);

    if (v)
      OK(!memcmp(v, expected, SIZE) && !munmap(v, SIZE));
    OK(pread(fd, actual, SIZE, 0) == SIZE && !memcmp(actual, expected, SIZE));
    printf("TR_OK %d\n", mode - NONE);
  }
  OK(!close(fd) && !unlink("transfer.data"));
  puts("TR_PASS");
}
