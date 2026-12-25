#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x)) {                                                                \
      printf("VM_FAIL line=%d errno=%d %s\n", __LINE__, errno, #x);            \
      return 1;                                                                \
    }                                                                          \
  } while (0)
#define PRIVATE (MAP_PRIVATE | MAP_ANONYMOUS)
#define FIXED (PRIVATE | MAP_FIXED)
#define NOREPLACE (PRIVATE | MAP_FIXED_NOREPLACE)
#define RW (PROT_READ | PROT_WRITE)

// The persona populates an entire 4 MiB service loan via copy-out before
// sealing the user mapping RX. Protecting a child page must detach on write.
static int file_rx(void) {
  const size_t loan = 4UL << 20;
  int fd = open("/vm.data", O_RDONLY);
  CHECK(fd >= 0);
  unsigned char *rx =
      mmap(NULL, loan, PROT_READ | PROT_EXEC, MAP_PRIVATE, fd, 0);
  CHECK(rx != MAP_FAILED);
  for (size_t i = 0; i < loan; i++)
    CHECK(rx[i] == (unsigned char)(i * 73 + (i >> 12) + (i >> 20)));
  CHECK(pread(fd, rx, 1, 0) == -1 && errno == EFAULT);
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    CHECK(mprotect(rx, loan, RW) == 0);
    CHECK(pread(fd, rx, loan, 0) == (ssize_t)loan);
    ((volatile unsigned char *)rx)[0] ^= 1;
    ((volatile unsigned char *)rx)[loan - 1] ^= 1;
    _exit(0);
  }
  int status;
  CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
        WEXITSTATUS(status) == 0);
  for (size_t i = 0; i < loan; i++)
    CHECK(rx[i] == (unsigned char)(i * 73 + (i >> 12) + (i >> 20)));
  CHECK(munmap(rx, loan) == 0);
  CHECK(close(fd) == 0);
  return 0;
}

int main(void) {
  CHECK(file_rx() == 0);
  const size_t page = 4096, block = 2UL << 20, huge = 128UL << 30;
  int fd = open("/bin/busybox", O_RDONLY);
  CHECK(fd >= 0);
  for (unsigned round = 0; round < 2; round++) {
    // Keep the reservation when splitting a guard and changing only two
    // adjacent pages on opposite sides of a 2 MiB boundary.
    unsigned char *base = (void *)(4UL << 30);
    CHECK(mmap(base, huge, PROT_NONE, NOREPLACE, -1, 0) == base);
    CHECK(mmap(base + block, page, RW, NOREPLACE, -1, 0) == MAP_FAILED &&
          errno == EEXIST);
    unsigned char *after = mmap(base, page, RW, PRIVATE, -1, 0);
    CHECK(after == base + huge);
    CHECK(munmap(after, page) == 0);
    unsigned char *part = base + (64UL << 30) - page;
    CHECK(pread(fd, part, 1, 0) == -1 && errno == EFAULT);
    CHECK(mprotect(part, 2 * page, RW) == 0);
    CHECK(part[0] == 0 && part[page] == 0);
    part[0] = 47;
    part[page] = 85;
    CHECK(mprotect(part, 2 * page, PROT_NONE) == 0);
    CHECK(mprotect(part, 2 * page, RW) == 0 && part[0] == 47 &&
          part[page] == 85);
    unsigned char *pool = base + block * 4;
    CHECK(mmap(pool, 512UL << 20, RW, FIXED, -1, 0) == pool);
    CHECK(pool[0] == 0 && pool[(512UL << 20) - 1] == 0);
    pool[0] = 31;
    pool[(512UL << 20) - 1] = 35;
    CHECK(munmap(base + block + page, page) == 0);
    CHECK(mprotect(base + block, 3 * page, RW) == -1 && errno == ENOMEM);
    CHECK(mmap(base + block + page, page, RW, NOREPLACE, -1, 0) ==
          base + block + page);
    CHECK(mmap(base + block, block, PROT_NONE, FIXED, -1, 0) == base + block);
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
      CHECK(pool[0] == 31 && part[page] == 85);
      ((volatile unsigned char *)pool)[0] = 95;
      ((volatile unsigned char *)part)[page] = 65;
      CHECK(mprotect(base + huge - page, page, RW) == 0);
      ((volatile unsigned char *)base)[huge - 1] = 3;
      CHECK(munmap(base, huge) == 0);
      _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
          WEXITSTATUS(status) == 0);
    CHECK(pool[0] == 31 && pool[(512UL << 20) - 1] == 35 && part[page] == 85);
    CHECK(pread(fd, base + huge - page, 1, 0) == -1 && errno == EFAULT);
    CHECK(mmap(base + block * 2, block, PROT_READ | PROT_EXEC,
               MAP_FIXED | MAP_PRIVATE, fd, 0) == base + block * 2);
    CHECK(!memcmp(base + block * 2, "\177ELF", 4));
    CHECK(munmap(base, huge) == 0);
  }
  CHECK(close(fd) == 0);
  puts("GLENDA_VM_PASS");
  return 0;
}
