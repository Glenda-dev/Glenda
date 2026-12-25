#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>

// Both LP64 ABIs put the full offset in argument four and flags in six.
// Raw syscalls keep libc fallbacks from hiding ENOSYS.
#define V(op, fd, vec, count, off, flags)                                      \
  syscall(SYS_##op, (long)(fd), (vec), (long)(count), (long)(off), 0L,         \
          (long)(flags))
#define EXPECT(expr, value, error)                                             \
  do {                                                                         \
    errno = 0;                                                                 \
    long result = (expr);                                                      \
    int err = errno;                                                           \
    if (result != (value) || ((error) && err != (error)) || err == ENOSYS) {   \
      printf("GLENDA_VECTOR_FAIL line %d %s returned %ld errno %d\n",          \
             __LINE__, #expr, result, err);                                    \
      return 1;                                                                \
    }                                                                          \
  } while (0)
#define OK(expr, value) EXPECT(expr, value, 0)
#define FAIL(expr, error) EXPECT(expr, -1, error)

enum { page = 4096, bulk = 65536, span = bulk + 2 * page };

static int copies(void) {
  static const int offsets[] = {0, 1, 2, 3, 4, 5, 6, 7, 8};
  static const int sizes[] = {
      31,  32,  33,  63,  64,       65,   127,      128,
      129, 191, 192, 193, page - 1, page, page + 1, 2 * page + 127,
      bulk};
  int fd = open("/copy.data", O_CREAT | O_EXCL | O_RDWR, 0600);
  OK(fd >= 0, 1);
  unsigned char *src = mmap(NULL, span, PROT_READ | PROT_WRITE,
                            MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  unsigned char *dst = mmap(NULL, span, PROT_READ | PROT_WRITE,
                            MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  OK(src != MAP_FAILED && dst != MAP_FAILED, 1);

  for (size_t a = 0; a < sizeof offsets / sizeof *offsets; ++a) {
    unsigned char *in = src + page + offsets[a];
    unsigned char *out = dst + page + offsets[a];
    for (size_t k = 0; k < sizeof sizes / sizeof *sizes; ++k) {
      int n = sizes[k];
      for (int j = 0; j < n; ++j)
        in[j] = (j * 37 + (j >> 8) + a * 71 + k * 13) & 255;
      memset(out - 64, 0xa5, n + 128);
      OK(pwrite(fd, in, n, 0), n);
      OK(pread(fd, out, n, 0), n);
      OK(memcmp(out, in, n), 0);
      for (int j = 0; j < 64; ++j)
        OK(out[j - 64] == 0xa5 && out[n + j] == 0xa5, 1);
    }
  }

  // Establish an independent reference for the fault and fork checks.
  unsigned char *reference = src + 2 * page;
  for (int j = 0; j < bulk; ++j)
    reference[j] = (j * 11 + (j >> 8)) & 255;
  OK(pwrite(fd, reference, bulk, 0), bulk);

  // A failed copy-in must not reach the file, even after a valid prefix.
  unsigned char *edge = src + page;
  memset(edge - 128, 0x5a, 128);
  OK(mprotect(edge, page, PROT_NONE), 0);
  FAIL(pwrite(fd, edge - 128, 129, 0), EFAULT);
  FAIL(pread(fd, edge - 128, 129, 0), EFAULT);
  OK(mprotect(edge, page, PROT_READ | PROT_WRITE), 0);
  OK(pread(fd, edge - 128, 128, 0), 128);
  OK(memcmp(edge - 128, reference, 128), 0);
  OK(pread(fd, dst, bulk, 0), bulk);
  OK(memcmp(dst, reference, bulk), 0);

  // The first child write to these private pages comes from kernel copy-out.
  memset(dst, 0x69, span);
  pid_t child = fork();
  OK(child >= 0, 1);
  if (!child) {
    int pass = pread(fd, dst + 4, bulk, 0) == bulk &&
               !memcmp(dst + 4, reference, bulk) && dst[3] == 0x69 &&
               dst[bulk + 4] == 0x69;
    _exit(pass ? 0 : 1);
  }
  int status;
  OK(waitpid(child, &status, 0), child);
  OK(WIFEXITED(status) && WEXITSTATUS(status) == 0, 1);
  for (int j = 0; j < span; ++j)
    if (dst[j] != 0x69)
      OK(dst[j], 0x69);
  OK(munmap(src, span), 0);
  OK(munmap(dst, span), 0);
  OK(close(fd), 0);
  OK(unlink("/copy.data"), 0);
  return 0;
}

int main(void) {
  int fd = open("/vector.data", O_CREAT | O_EXCL | O_RDWR, 0600);
  OK(fd >= 0, 1);
  int other = dup(fd);
  OK(other >= 0, 1);
  struct iovec seed[] = {{"abc", 3}, {NULL, 0}, {"defgh", 5}};
  struct iovec xy[] = {{"X", 1}, {"Y", 1}};
  char buf[16] = {0};
  struct iovec in[] = {{buf, 2}, {NULL, 0}, {buf + 2, 4}};

  OK(V(pwritev, fd, seed, 3, 0, 0), 8);
  OK(lseek(other, 0, SEEK_CUR), 0);
  OK(V(preadv, fd, in, 3, 1, 0), 6);
  OK(memcmp(buf, "bcdefg", 6), 0);
  OK(lseek(other, 0, SEEK_CUR), 0);
  OK(V(preadv2, other, in, 1, -1, 0), 2);
  OK(memcmp(buf, "ab", 2), 0);
  OK(lseek(fd, 0, SEEK_CUR), 2);
  OK(V(pwritev2, fd, xy, 2, -1, RWF_DSYNC), 2);
  OK(lseek(other, 0, SEEK_CUR), 4);

  memset(buf, '?', sizeof buf);
  OK(V(preadv2, fd, in, 3, 5, 0), 3);
  OK(memcmp(buf, "fgh???", 6), 0);
  OK(V(preadv, fd, in, 3, 8, 0), 0);
  OK(V(preadv, fd, in, 3, 1L << 32, 0), 0);
  OK(V(preadv2, fd, in, 3, (1L << 32) + 1, 0), 0);
  OK(V(preadv, fd, NULL, 0, 0, 0), 0);
  OK(V(pwritev, fd, seed + 1, 1, 99, 0), 0);
  OK(lseek(other, 0, SEEK_CUR), 4);

  struct iovec tail[] = {{"IJ", 2}, {"KL", 2}, {"MN", 2}};
  int flags = fcntl(fd, F_GETFL);
  OK(flags >= 0 && !(flags & O_APPEND), 1);
  OK(V(pwritev2, fd, tail, 1, 1, RWF_APPEND | RWF_SYNC), 2);
  OK(fcntl(other, F_GETFL), flags);
  OK(lseek(other, 0, SEEK_CUR), 4);
  OK(V(pwritev2, other, tail + 1, 1, -1, RWF_APPEND), 2);
  OK(lseek(fd, 0, SEEK_CUR), 12);
  OK(fcntl(fd, F_SETFL, flags | O_APPEND), 0);
  OK(V(pwritev, other, tail + 2, 1, 0, 0), 2);
  struct iovec q = {"Q", 1};
  OK(V(pwritev2, fd, &q, 1, 0, RWF_NOAPPEND), 1);
  OK(fcntl(other, F_GETFL), flags | O_APPEND);
  OK(pwrite(other, "Z", 1, 1), 1);
  OK(fcntl(fd, F_GETFL), flags | O_APPEND);
  OK(lseek(fd, 0, SEEK_CUR), 12);

  FAIL(V(preadv, fd, in, 3, -1, 0), EINVAL);
  FAIL(V(pwritev, fd, xy, 2, -1, 0), EINVAL);
  FAIL(V(preadv2, fd, in, 3, -2, 0), EINVAL);
  FAIL(V(pwritev2, fd, xy, 2, -2, 0), EINVAL);
  FAIL(V(preadv2, fd, in, 3, 0, RWF_NOWAIT), EOPNOTSUPP);
  FAIL(V(pwritev2, fd, xy, 2, 0, RWF_HIPRI), EOPNOTSUPP);
  FAIL(V(pwritev2, fd, xy, 2, 0, RWF_APPEND | RWF_NOAPPEND), EINVAL);
  FAIL(V(preadv, -1, in, 3, 0, 0), EBADF);
  FAIL(V(pwritev, fd, NULL, 1, 0, 0), EFAULT);
  FAIL(V(preadv, fd, in, UIO_MAXIOV + 1, 0, 0), EINVAL);
  OK(lseek(other, 0, SEEK_CUR), 12);

  int pipefd[2];
  OK(pipe(pipefd), 0);
  FAIL(V(pwritev, pipefd[1], xy, 2, 0, 0), ESPIPE);
  FAIL(V(preadv2, pipefd[0], in, 1, 0, 0), ESPIPE);
  OK(V(pwritev2, pipefd[1], xy, 2, -1, 0), 2);
  OK(V(preadv2, pipefd[0], in, 1, -1, 0), 2);
  OK(memcmp(buf, "XY", 2), 0);
  OK(close(pipefd[0]), 0);
  OK(close(pipefd[1]), 0);
  OK(pread(fd, buf, sizeof buf, 0), 14);
  OK(memcmp(buf, "QZXYefghIJKLMN", 14), 0);
  OK(close(other), 0);
  OK(close(fd), 0);
  OK(copies(), 0);
  puts("GLENDA_VECTOR_PASS");
  return 0;
}
