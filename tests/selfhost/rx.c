#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x)) {                                                                \
      fprintf(stderr, "RX_FAIL %d %s errno=%d\n", __LINE__, #x, errno);        \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
#define RW (PROT_READ | PROT_WRITE)
#define RX (PROT_READ | PROT_EXEC)
enum { page = 4096, big = 8 << 20 };

static uint64_t now(void) {
  struct timespec ts;
  CHECK(!clock_gettime(CLOCK_MONOTONIC, &ts));
  return ts.tv_sec * 1000000000ULL + ts.tv_nsec;
}
static unsigned char *reserve(size_t n) {
  void *p = mmap(NULL, n, RW, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK(p != MAP_FAILED);
  return p;
}

// Eight bytes, with the immediate in the first instruction and the
// return in the last four bytes. The cross-page case spans two frames.
static void emit(unsigned char *p, unsigned v) {
  CHECK(v <= 2047);
#if defined(__aarch64__)
  const uint32_t code[] = {0x52800000u | (v << 5), 0xd65f03c0u};
#elif defined(__riscv) && __riscv_xlen == 64
  const uint32_t code[] = {(v << 20) | 0x513u, 0x8067u};
#elif defined(__x86_64__)
  const unsigned char code[] = {0xb8, v & 255, v >> 8, 0, 0, 0x90, 0x90, 0xc3};
#else
#error unsupported architecture
#endif
  memcpy(p, code, sizeof code);
}
static unsigned run(unsigned char *p) {
  return ((unsigned (*)(void))(void *)p)();
}

static void changes(int guest) {
  const size_t sizes[] = {page,      2 * page,  31 * page,
                          32 * page, 33 * page, 513 * page};
  for (size_t k = 0; k < sizeof sizes / sizeof *sizes; k++) {
    size_t n = sizes[k];
    unsigned char *base = reserve(n + 2 * page), *p = base + page;
    base[0] = 17;
    p[n] = 19;
    for (unsigned round = 1; round <= 24; round++) {
      CHECK(!mprotect(p, n, RW));
      for (size_t pos = 0; pos < n; pos += page)
        emit(p + pos, round + pos / page);
      emit(p + n - 8, round + 700);
      if (n > page)
        emit(p + page - 4, round + 800);
      if (guest)
        CHECK(mprotect(p, n, RW | PROT_EXEC) == -1 && errno == EINVAL);
      CHECK(!mprotect(p, n - 1, RX));
      for (size_t pos = 0; pos < n; pos += page)
        if (n == page || pos != page)
          CHECK(run(p + pos) == round + pos / page);
      CHECK(run(p + n - 8) == round + 700);
      if (n > page)
        CHECK(run(p + page - 4) == round + 800);
      base[0]++;
      p[n]++;
    }
    CHECK(base[0] == 41 && p[n] == 43);
    CHECK(!munmap(base, n + 2 * page));
  }
  puts("RX_OK boundaries");
  size_t n = 33 * page;
  unsigned char *p = reserve(n);
  emit(p, 17);
  emit(p + n - 8, 35);
  CHECK(!mprotect(p, n, RX));
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    CHECK(run(p) == 17 && run(p + n - 8) == 35);
    CHECK(!mprotect(p, n, RW));
    emit(p, 101);
    emit(p + n - 8, 202);
    CHECK(!mprotect(p, n, RX));
    CHECK(run(p) == 101 && run(p + n - 8) == 202);
    _exit(0);
  }
  int status;
  CHECK(waitpid(child, &status, 0) == child && status == 0);
  CHECK(run(p) == 17 && run(p + n - 8) == 35);
  CHECK(!mprotect(p, n, RW));
  CHECK(!munmap(p + 31 * page, page));
  CHECK(mprotect(p, n, RX) == -1 && errno == ENOMEM);
  if (guest)
    emit(p, 77); // Glenda preflights the whole range.
  CHECK(!munmap(p, n));
  puts("RX_OK cow");
}

// Time protection only. Separately exercise the complete private file
// mapping, and keep an R-only transition as a timing control.
static void samples(int fd, int kind, size_t n, int count) {
  unsigned char *p = reserve(n);
  // One service loan is at most 4 MiB. Populate the full region before timing.
  size_t chunk = n < (4u << 20) ? n : (4u << 20);
  for (size_t off = 0; off < n; off += chunk)
    CHECK(pread(fd, p + off, chunk, off) == (ssize_t)chunk);
  for (int round = -1; round < 5; round++) {
    uint64_t sum = 0;
    for (int i = 0; i < count; i++) {
      int mode = kind % 3;
      if (mode != 2) {
        CHECK(!mprotect(p, n, RW));
        emit(p, i + 1);
        emit(p + n - 8, i + 2);
        uint64_t start = now();
        CHECK(!mprotect(p, n, mode == 0 ? PROT_READ : RX));
        sum += now() - start;
        if (mode == 1)
          CHECK(run(p) == (unsigned)i + 1 && run(p + n - 8) == (unsigned)i + 2);
      } else {
        uint64_t start = now();
        unsigned char *q = mmap(NULL, n, RX, MAP_PRIVATE, fd, 0);
        sum += now() - start;
        CHECK(q != MAP_FAILED && run(q) == 55 && run(q + n - 8) == 66);
        CHECK(!munmap(q, n));
      }
    }
    if (round >= 0)
      printf("RX_TIME %d %d %d %llu\n", kind, round, count,
             (unsigned long long)sum);
  }
  CHECK(!munmap(p, n));
}

int main(int argc, char **argv) {
  CHECK(argc == 2);
  int guest = !strcmp(argv[1], "guest");
  CHECK(guest || !strcmp(argv[1], "host"));
  changes(guest);
  int fd = open("rx.bin", O_RDWR | O_CREAT | O_EXCL, 0600);
  CHECK(fd >= 0);
  unsigned char *p = reserve(big);
  memset(p, 0x45, big);
  emit(p, 55);
  emit(p + page - 8, 66);
  emit(p + big - 8, 66);
  for (size_t pos = 0; pos < big; pos += 1 << 20)
    CHECK(write(fd, p + pos, 1 << 20) == 1 << 20);
  CHECK(!munmap(p, big) && !fsync(fd));
  for (int k = 0; k < 6; k++)
    samples(fd, k, k < 3 ? page : big, k < 3 ? 64 : 4);
  CHECK(!close(fd) && !unlink("rx.bin"));
  puts("RX_PASS");
  return 0;
}
