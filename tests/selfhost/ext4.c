#define _GNU_SOURCE
#include <assert.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
static uint64_t micros(void) {
  struct timespec ts;
  assert(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
  return ts.tv_sec * 1000000ULL + ts.tv_nsec / 1000;
}
enum { loan = 4 << 20, total = 32 << 20 };
static unsigned char data[loan], tmp[loan];
// Keep the file allocated. Change one byte in each 64 KiB request so a
// cached no-op cannot satisfy the final content check.
static void overwrite(void) {
  const int chunk = 65536;
  int fd = open("/compile.out", O_CREAT | O_EXCL | O_RDWR, 0600);
  assert(fd >= 0);
  for (int off = 0; off < total; off += chunk)
    assert(pwrite(fd, data, chunk, off) == chunk);
  for (int i = 0; i < 7; i++) {
    data[0] ^= 1;
    uint64_t start = micros();
    for (int off = 0; off < total; off += chunk)
      assert(pwrite(fd, data, chunk, off) == chunk);
    printf("OVERWRITE %d %lu\n", i, (unsigned long)(micros() - start));
  }
  for (int off = 0; off < total; off += chunk) {
    assert(pread(fd, tmp, chunk, off) == chunk);
    assert(!memcmp(tmp, data, chunk));
  }
  data[0] ^= 1;
  assert(close(fd) == 0 && unlink("/compile.out") == 0);
}

static void cycle(void) {

  for (int block = 65536; block <= loan; block *= 64) {
    for (int i = 0; i < 3; i++) {
      int fd = open("/compile.out", O_CREAT | O_EXCL | O_RDWR, 0600);
      assert(fd >= 0);
      uint64_t a = micros();
      for (int off = 0; off < total; off += block)
        assert(pwrite(fd, data, block, off) == block);
      uint64_t b = micros();
      for (int off = 0; off < total; off += block)
        assert(pwrite(fd, data, block, off) == block);
      uint64_t c = micros();
      for (int off = 0; off < total; off += block) {
        assert(pread(fd, tmp, block, off) == block);
        assert(!memcmp(tmp, data, block));
      }
      uint64_t d = micros();
      assert(ftruncate(fd, 0) == 0);
      uint64_t e = micros();
      assert(close(fd) == 0 && unlink("/compile.out") == 0);
      printf("EXT %d %lu %lu %lu %lu\n", block, (unsigned long)(b - a),
             (unsigned long)(c - b), (unsigned long)(d - c),
             (unsigned long)(e - d));
    }
  }
}

int main(int argc, char **argv) {
  int fd = open("/vm.data", O_RDONLY);
  assert(fd >= 0 && read(fd, data, loan) == loan && close(fd) == 0);
  if (argc == 2 && !strcmp(argv[1], "overwrite"))
    overwrite();
  else {
    assert(argc == 1);
    cycle();
  }
  fd = open("/compile.out", O_CREAT | O_EXCL | O_RDWR, 0600);
  assert(fd >= 0);
  assert(write(fd, data, loan) == loan);
  assert(write(fd, data, 37) == 37);
  assert(close(fd) == 0);
  puts("GLENDA_VM_PASS");
}
