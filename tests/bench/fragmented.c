// Keep both measured files on the disposable layer for host extent inspection.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum { block = 4096, chunk = 16 * block, guard = 32, iterations = 128 };
_Alignas(4096) static unsigned char data[chunk], arena[chunk + 2 * guard];
static const char spacer[] = "/var/tmp/glenda-spacer";

static void check(int ok, int line) {
  if (!ok) {
    fprintf(stderr, "extent benchmark failed on line %d, errno=%d\n", line,
            errno);
    _exit(1);
  }
}
#define CHECK(test) check(!!(test), __LINE__)

static int create(const char *path) {
  int fd = open(path, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
  CHECK(fd >= 0);
  return fd;
}

static uint64_t now(void) {
  struct timespec t;
  CHECK(clock_gettime(CLOCK_MONOTONIC, &t) == 0);
  return (uint64_t)t.tv_sec * 1000000000ull + t.tv_nsec;
}

static void verify(void) {
  CHECK(!memcmp(arena + guard, data, chunk));
  for (int i = 0; i < guard; ++i)
    CHECK(arena[i] == 0xa5 && arena[guard + chunk + i] == 0xa5);
}

static void measure(int fd, const char *name, int trial) {
  memset(arena, 0xa5, sizeof(arena));
  uint64_t start = now();
  for (int i = 0; i < iterations; ++i)
    CHECK(pread(fd, arena + guard, chunk, 0) == chunk);
  uint64_t elapsed = now() - start;
  verify();
  printf("GLENDA_BENCH %s %d %d %d %" PRIu64 "\n", name, trial, iterations,
         chunk, elapsed);
  fflush(stdout);
}

int main(void) {
  int split = create("/var/tmp/glenda-fragmented");
  int gap = create(spacer);
  int linear = create("/var/tmp/glenda-contiguous");
  for (int i = 0; i < chunk; ++i)
    data[i] = (unsigned char)(i * 113 + i / block);
  for (int off = 0; off < chunk; off += block) {
    CHECK(pwrite(split, data + off, block, off) == block);
    CHECK(pwrite(gap, data, block, off) == block);
  }
  CHECK(pwrite(linear, data, chunk, 0) == chunk);
  CHECK(fsync(linear) == 0);
  int files[] = {linear, split};
  const char *names[] = {"pread_contiguous_64k", "pread_fragmented_64k"};
  for (int i = 0; i < 2; ++i) {
    memset(arena, 0xa5, sizeof(arena));
    CHECK(pread(files[i], arena + guard, chunk, 0) == chunk);
    verify();
    CHECK(pread(files[i], arena, 1, chunk) == 0);
  }
  for (int trial = 0; trial < 5; ++trial)
    for (int i = 0; i < 2; ++i) {
      int which = (trial + i) % 2;
      measure(files[which], names[which], trial);
    }
  CHECK(close(split) == 0 && close(linear) == 0 && close(gap) == 0);
  CHECK(unlink(spacer) == 0);
  puts("GLENDA_BENCH_DONE");
  return 0;
}
