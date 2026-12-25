#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x)) {                                                                \
      fprintf(stderr, "range check %d errno %d: %s\n", __LINE__, errno, #x);   \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
#define ERROR(op, err)                                                         \
  do {                                                                         \
    errno = 0;                                                                 \
    CHECK((op) == -1 && errno == (err));                                       \
  } while (0)
#define COPY(a, b, c, d, e, f)                                                 \
  syscall(SYS_copy_file_range, (a), (b), (c), (d), (size_t)(e), (f))
static off_t pos(int fd) { return lseek(fd, 0, SEEK_CUR); }
static int create(const char *path) {
  int fd = open(path, O_CREAT | O_EXCL | O_RDWR, 0600);
  CHECK(fd >= 0);
  return fd;
}
static void checkfile(int fd, off_t off, const char *expected, size_t size) {
  char buf[4096];
  CHECK(size <= sizeof buf && pread(fd, buf, size, off) == (ssize_t)size &&
        memcmp(buf, expected, size) == 0);
}

static void errors(int a, int b) {
  int append = open("dst", O_WRONLY | O_APPEND), rd = open("dst", O_RDONLY),
      wr = open("src", O_WRONLY);
  int path = open("src", O_PATH), dir = open(".", O_DIRECTORY | O_RDONLY),
      pipes[2];
  CHECK(append >= 0 && rd >= 0 && wr >= 0 && path >= 0 && dir >= 0 &&
        !pipe(pipes));
  ERROR(COPY(-1, NULL, b, NULL, 1, 0), EBADF);
  ERROR(COPY(a, NULL, -1, NULL, 1, 0), EBADF);
  ERROR(COPY(wr, NULL, b, NULL, 1, 0), EBADF);
  ERROR(COPY(a, NULL, rd, NULL, 1, 0), EBADF);
  ERROR(COPY(path, NULL, b, NULL, 1, 0), EBADF);
  ERROR(COPY(a, NULL, append, NULL, 1, 0), EBADF);
  ERROR(COPY(a, NULL, append, NULL, 0, 0), EBADF);
  ERROR(COPY(dir, NULL, b, NULL, 1, 0), EISDIR);
  ERROR(COPY(a, NULL, dir, NULL, 1, 0), EISDIR);
  ERROR(COPY(pipes[0], NULL, b, NULL, 1, 0), EINVAL);
  ERROR(COPY(a, NULL, pipes[1], NULL, 1, 0), EINVAL);
  ERROR(COPY(a, NULL, b, NULL, 1, 1), EINVAL);
  ERROR(COPY(a, (void *)1, b, NULL, 1, 0), EFAULT);
  ERROR(COPY(a, NULL, b, (void *)1, 1, 0), EFAULT);
  ERROR(COPY(a, (void *)1, -1, NULL, 1, 0), EBADF);
  off_t off = -1;
  ERROR(COPY(a, &off, b, NULL, 1, 0), EOVERFLOW);
  off = -2;
  ERROR(COPY(a, NULL, b, &off, 1, 0), EINVAL);
  off = INT64_MAX;
  ERROR(COPY(a, NULL, b, &off, 1, 0), EFBIG);
  off = 1;
  ERROR(COPY(a, &off, b, NULL, SIZE_MAX, 0), EOVERFLOW);
  CHECK(off == 1 && pos(a) == 0 && pos(b) == 0);
  struct stat st;
  CHECK(!fstat(b, &st) && st.st_size == 0);
  CHECK(!close(append) && !close(rd) && !close(wr) && !close(path) &&
        !close(dir) && !close(pipes[0]) && !close(pipes[1]));
  puts("RANGE_OK errors");
}
static void offsets(int a, int b) {
  int aa = dup(a), bb = dup(b);
  CHECK(aa >= 0 && bb >= 0);
  CHECK(COPY(a, NULL, b, NULL, 0, 0) == 0 &&
        COPY(aa, NULL, bb, NULL, 2, 0) == 2);
  CHECK(pos(a) == 2 && pos(b) == 2);
  off_t i = 4, j = 1;
  CHECK(COPY(a, &i, b, NULL, 2, 0) == 2 && i == 6 && pos(aa) == 2 &&
        pos(bb) == 4);
  CHECK(COPY(a, NULL, b, &j, 2, 0) == 2 && j == 3 && pos(aa) == 4 &&
        pos(bb) == 4);
  CHECK(COPY(a, &i, b, &j, 99, 0) == 2 && i == 8 && j == 5 && pos(a) == 4 &&
        pos(b) == 4);
  CHECK(COPY(a, &i, b, &j, 4, 0) == 0 && i == 8 && j == 5);
  checkfile(b, 0, "acdgh", 5);
  CHECK(link("src", "alias") == 0);
  int alias = open("alias", O_RDWR);
  CHECK(alias >= 0);
  i = 0;
  j = 1;
  ERROR(COPY(a, &i, alias, &j, 3, 0), EINVAL);
  ERROR(COPY(a, NULL, aa, NULL, 3, 0), EINVAL);
  CHECK(pos(a) == 4 && pos(alias) == 0 && i == 0 && j == 1);
  i = 7;
  j = 6;
  CHECK(COPY(a, &i, alias, &j, 3, 0) == 1 && i == 8 && j == 7);
  checkfile(a, 0, "abcdefhh", 8);
  CHECK(!close(alias) && !unlink("alias") && !close(aa) && !close(bb));
  puts("RANGE_OK offsets");
}
static void latefault(int a, int b) {
  off_t *bad = mmap(NULL, 4096, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK(bad != MAP_FAILED);
  CHECK(lseek(a, 0, SEEK_SET) == 0 && lseek(b, 0, SEEK_SET) == 0);
  ERROR(COPY(a, bad, b, NULL, 2, 0), EFAULT);
  CHECK(pos(a) == 0 && pos(b) == 2);
  ERROR(COPY(a, NULL, b, bad, 2, 0), EFAULT);
  CHECK(pos(a) == 2 && pos(b) == 2);
  off_t j = 2;
  ERROR(COPY(a, bad, b, &j, 2, 0), EFAULT);
  CHECK(j == 4 && !munmap(bad, 4096));
  checkfile(b, 0, "abab", 4);
  puts("RANGE_OK fault");
}
static void mapped(int a, int b) {
  CHECK(!ftruncate(a, 4096) && !ftruncate(b, 4096));
  char *src = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, a, 0);
  char *dst = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, b, 0);
  CHECK(src != MAP_FAILED && dst != MAP_FAILED);
  memcpy(src + 81, "fresh", 5);
  dst[0] = '!';
  off_t i = 81, j = 103;
  CHECK(COPY(a, &i, b, &j, 5, 0) == 5);
  CHECK(!memcmp(dst + 103, "fresh", 5) && dst[0] == '!');
  CHECK(!msync(dst, 4096, MS_SYNC));
  CHECK(!munmap(src, 4096) && !munmap(dst, 4096));
  checkfile(b, 103, "fresh", 5);
  checkfile(b, 0, "!", 1);
  puts("RANGE_OK mapped");
}
static void large(int a, int b, int host) {
  enum { loan = 4 << 20 };
  static char bytes[65536], readback[65536];
  CHECK(!ftruncate(a, 0) && !ftruncate(b, 0) && lseek(a, 0, 0) == 0 &&
        lseek(b, 0, 0) == 0);
  for (int k = 0; k < 65; k++) {
    for (size_t j = 0; j < sizeof bytes; j++)
      bytes[j] = (char)(k + j * 73);
    CHECK(write(a, bytes, sizeof bytes) == sizeof bytes);
  }
  CHECK(lseek(a, 0, 0) == 0);
  off_t i = 0, j = loan;
  ERROR(COPY(a, &i, a, &j, loan + 1, 0), EINVAL);
  ssize_t n = COPY(a, NULL, b, NULL, loan + 1, 0);
  CHECK(n > 0 && n <= loan + 1 && (host || n == loan));
  while (n < loan + 1) {
    ssize_t r = COPY(a, NULL, b, NULL, loan + 1 - n, 0);
    CHECK(r > 0);
    n += r;
  }
  CHECK(pos(a) == loan + 1 && pos(b) == loan + 1);
  for (int k = 0; k < 65; k++) {
    size_t len = k == 64 ? 1 : sizeof bytes;
    CHECK(pread(b, readback, len, k * sizeof bytes) == (ssize_t)len);
    for (size_t j = 0; j < len; j++)
      CHECK(readback[j] == (char)(k + j * 73));
  }
  puts("RANGE_OK large");
}
int main(int argc, char **argv) {
  CHECK(argc == 2);
  if (!strcmp(argv[1], "legacy")) {
    ERROR(COPY(-1, NULL, -1, NULL, 1, 0), ENOSYS);
    puts("COPY_RANGE_PASS");
    return 0;
  }
  int a = create("src"), b = create("dst");
  CHECK(write(a, "abcdefgh", 8) == 8 && lseek(a, 0, SEEK_SET) == 0);
  errors(a, b);
  offsets(a, b);
  latefault(a, b);
  mapped(a, b);
  large(a, b, !strcmp(argv[1], "host"));
  char temp[] = "/dev/shm/range.XXXXXX";
  int tmp = mkstemp(temp);
  CHECK(tmp >= 0 && !unlink(temp));
  ERROR(COPY(a, NULL, tmp, NULL, 2, 0), EXDEV);
  CHECK(!close(tmp) && !close(a) && !close(b) && !unlink("src") &&
        !unlink("dst"));
  puts("RANGE_OK cross");
  puts("COPY_RANGE_PASS");
  return 0;
}
