// Dynamic musl workload for the two directions of the user-page copy.
// Keep the file range, base alignment and number of page crossings fixed.
// Only the low three address bits vary within each direction.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum { chunk = 65536, guard = 32, offsets = 8, trials = 5, iterations = 64 };
_Alignas(4096) static unsigned char arena[chunk + 2 * guard + offsets];
_Alignas(4096) static unsigned char expected[chunk], observed[chunk];
static const char path[] = "/var/tmp/glenda-offsets";

static void check(int ok, int line) {
  if (!ok) {
    fprintf(stderr, "offset benchmark failed on line %d, errno=%d\n", line,
            errno);
    _exit(1);
  }
}
#define CHECK(test) check(!!(test), __LINE__)

static uint64_t now(void) {
  struct timespec t;
  CHECK(clock_gettime(CLOCK_MONOTONIC, &t) == 0);
  return (uint64_t)t.tv_sec * 1000000000ull + t.tv_nsec;
}

static void measure(int fd, int writing, int off) {
  unsigned char *p = arena + guard + off;
  CHECK(((uintptr_t)p & 7) == (unsigned)off);
  memset(arena, 0xa5, sizeof(arena));
  for (int i = 0; i < chunk; ++i)
    expected[i] = (unsigned char)(i * 113 + i / 251 + off);
  memcpy(p, expected, chunk);
  CHECK(pwrite(fd, p, chunk, 0) == chunk);
  memset(p, 0, chunk);
  CHECK(pread(fd, p, chunk, 0) == chunk && !memcmp(p, expected, chunk));

  for (int trial = 0; trial < trials; ++trial) {
    if (!writing)
      memset(p, 0, chunk);
    uint64_t start = now();
    if (writing) {
      for (int i = 0; i < iterations; ++i) {
        ++p[0];
        CHECK(pwrite(fd, p, chunk, 0) == chunk);
      }
    } else {
      for (int i = 0; i < iterations; ++i)
        CHECK(pread(fd, p, chunk, 0) == chunk);
    }
    uint64_t elapsed = now() - start;

    // Full comparisons, guard checks and printing stay outside the timer.
    if (writing) {
      expected[0] += iterations;
      CHECK(pread(fd, observed, chunk, 0) == chunk);
      CHECK(!memcmp(observed, expected, chunk));
    }
    CHECK(!memcmp(p, expected, chunk));
    for (int i = 0; i < guard; ++i)
      CHECK(p[-1 - i] == 0xa5 && p[chunk + i] == 0xa5);
    printf("GLENDA_BENCH %s_off%d %d %d %d %" PRIu64 "\n",
           writing ? "pwrite" : "pread", off, trial, iterations, chunk,
           elapsed);
    fflush(stdout);
  }
}

int main(void) {
  int fd = open(path, O_RDWR | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
  CHECK(fd >= 0);
  CHECK(pwrite(fd, expected, chunk, 0) == chunk && fsync(fd) == 0);
  // Alternate directions and interleave address classes deterministically.
  for (int i = 0; i < offsets; ++i)
    for (int wr = 0; wr < 2; ++wr)
      measure(fd, wr, (5 * i) % offsets);
  CHECK(close(fd) == 0 && unlink(path) == 0);
  puts("GLENDA_BENCH_DONE");
  return 0;
}
