#define _GNU_SOURCE
#include <assert.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
static uint64_t now(void) {
  struct timespec ts;
  assert(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
  return ts.tv_sec * 1000000000ULL + ts.tv_nsec;
}
int main(void) {
  int f = open("/vm.data", O_RDONLY);
  assert(f >= 0);
  size_t n = 4 << 20;
  for (int t = 0; t < 3; t++) {
    uint64_t sum[7] = {};
    for (int i = 0; i < 32; i++) {
      uint64_t start = now();
      void *p = mmap(0, n, 3, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
      assert(p != MAP_FAILED);
      uint64_t a = now();
      assert(pread(f, p, n, 0) == (ssize_t)n);
      uint64_t b = now();
      assert(pread(f, p, n, 0) == (ssize_t)n);
      uint64_t c = now();
      assert(mprotect(p, n, 5) == 0);
      uint64_t d = now();
      assert(munmap(p, n) == 0);
      uint64_t e = now();
      p = mmap(0, n, 5, MAP_PRIVATE, f, 0);
      assert(p != MAP_FAILED);
      uint64_t g = now();
      for (size_t k = 0; k < n; k += 4096)
        assert(((const unsigned char *)p)[k] ==
               (unsigned char)(k * 73 + (k >> 12) + (k >> 20)));
      uint64_t checked = now();
      assert(munmap(p, n) == 0);
      uint64_t h = now();
      sum[0] += a - start;
      sum[1] += b - a;
      sum[2] += c - b;
      sum[3] += d - c;
      sum[4] += e - d;
      sum[5] += g - e;
      sum[6] += h - checked;
    }
    for (int j = 0; j < 7; j++)
      printf(" %llu", (unsigned long long)sum[j] / 1000000ULL);
    puts("");
  }
  puts("GLENDA_VM_PASS");
}
