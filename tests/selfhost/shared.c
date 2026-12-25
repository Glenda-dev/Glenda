#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(test)                                                            \
  do {                                                                         \
    if (!(test)) {                                                             \
      fprintf(stderr, "shared line %d errno %d\n", __LINE__, errno);           \
      return 1;                                                                \
    }                                                                          \
  } while (0)

static void *thread_write(void *mapping) {
  unsigned char *bytes = mapping;
  bytes[1] = 0x62;
  return mapping;
}

int main(void) {
  enum { page = 4096, bytes = 4 * 1024 * 1024 + 37 };
  unsigned char *scratch =
      mmap(NULL, page, 3, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK(scratch != MAP_FAILED);
  scratch[71] = 101;
  CHECK(madvise(scratch, page, MADV_DONTNEED) == 0 && scratch[71] == 0);
  CHECK(munmap(scratch, page) == 0);
  const char *path = "/mapped.data";
  int fd = open(path, O_CREAT | O_TRUNC | O_RDWR, 0600);
  CHECK(fd >= 0);
  CHECK(fallocate(fd, 0, 0, bytes) == 0);
  CHECK(ftruncate(fd, bytes) == 0);
  CHECK(posix_fadvise(fd, 0, bytes, POSIX_FADV_SEQUENTIAL) == 0);
  unsigned char *a =
      mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  CHECK(a != MAP_FAILED);
  CHECK(madvise(a, bytes, MADV_RANDOM) == 0);
  a[2 * page + 10] = 23;
  unsigned char direct = 0;
  CHECK(pread(fd, &direct, 1, 2 * page + 10) == 1 && direct == 23);
  direct = 91;
  CHECK(pwrite(fd, &direct, 1, 2 * page + 10) == 1);
  CHECK(a[2 * page + 10] == 91);
  CHECK(fallocate(fd, 0, 2 * page, 2 * page) == 0);
  CHECK(pread(fd, &direct, 1, 2 * page + 10) == 1 && direct == 91);
  CHECK(ftruncate(fd, 2 * page + 1) == 0 && ftruncate(fd, bytes) == 0);
  CHECK(a[2 * page + 10] == 0);
  a[0] = 11;
  a[page + 1] = 22;
  a[bytes - 1] = 33;
  a[bytes] = 99; // Padding on the last page cannot extend the file.
  unsigned char *b = mmap(NULL, page, PROT_READ, MAP_SHARED, fd, page);
  CHECK(b != MAP_FAILED && b[1] == 22);
  CHECK(close(fd) == 0);
  CHECK(msync(a + 1, page, MS_SYNC) == -1 && errno == EINVAL);
  CHECK(msync(a, page, MS_ASYNC | MS_SYNC) == -1 && errno == EINVAL);
  pid_t pid = fork();
  CHECK(pid >= 0);
  if (!pid) {
    a[page + 1] = 44;
    if (b[1] != 44)
      _exit(2);
    a[bytes - 1] = 55;
    _exit(0);
  }
  int status;
  CHECK(waitpid(pid, &status, 0) == pid && status == 0);
  CHECK(a[bytes - 1] == 55 && b[1] == 44);
  CHECK(munmap(b, page) == 0);
  CHECK(execl("/does-not-exist", "missing", (char *)NULL) == -1 &&
        errno == ENOENT);
  CHECK(a[0] == 11);
  a[0] = 66;
  CHECK(msync(a, bytes, MS_SYNC) == 0);
  fd = open(path, O_RDONLY);
  CHECK(fd >= 0);
  struct stat st;
  CHECK(fstat(fd, &st) == 0 && st.st_size == bytes);
  unsigned char value;
  CHECK(pread(fd, &value, 1, 0) == 1 && value == 66);
  CHECK(mmap(NULL, page, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) ==
            MAP_FAILED &&
        errno == EACCES);
  a[page + 1] = 77;
  CHECK(munmap(a + page, page) == 0);
  CHECK(pread(fd, &value, 1, page + 1) == 1 && value == 77);
  CHECK(msync(a, 3 * page, MS_SYNC) == -1 && errno == ENOMEM);
  a[0] = 88;
  CHECK(mmap(a, page, PROT_READ | PROT_WRITE,
             MAP_PRIVATE | MAP_FIXED | MAP_ANONYMOUS, -1, 0) == a);
  CHECK(a[0] == 0 && pread(fd, &value, 1, 0) == 1 && value == 88);
  a[bytes - 1] = 111;
  CHECK(mprotect(a + 2 * page, bytes - 2 * page, PROT_NONE) == 0);
  CHECK(munmap(a, bytes) == 0);
  CHECK(pread(fd, &value, 1, bytes - 1) == 1 && value == 111);
  CHECK(close(fd) == 0 && unlink(path) == 0);
  // A closed and unlinked file must stay alive while a mapping refers
  // to it. Recreating the pathname must not alias that old mapping.
  fd = open(path, O_CREAT | O_RDWR | O_EXCL, 0600);
  CHECK(fd >= 0 && ftruncate(fd, 3) == 0);
  a = mmap(NULL, page, 3, MAP_SHARED, fd, 0);
  CHECK(a != MAP_FAILED && close(fd) == 0 && unlink(path) == 0);
  fd = open(path, O_CREAT | O_RDWR | O_EXCL, 0600);
  CHECK(fd >= 0 && ftruncate(fd, 3) == 0);
  b = mmap(NULL, page, 3, MAP_SHARED, fd, 0);
  CHECK(b != MAP_FAILED && close(fd) == 0);
  a[0] = 42;
  CHECK(msync(a, page, MS_ASYNC) == 0 && b[0] == 0 && munmap(a, page) == 0);
  // No explicit msync or munmap for b. Verify exit writeback on the host
  // after the guest checkpoint and a read-only e2fsck.
  b[0] = 0x61;
  pthread_t thread;
  void *result = NULL;
  CHECK(pthread_create(&thread, NULL, thread_write, b) == 0);
  CHECK(pthread_join(thread, &result) == 0 && result == b && b[1] == 0x62);
  b[2] = 0x63;
  puts("GLENDA_SHARED_PASS");
  return 0;
}
