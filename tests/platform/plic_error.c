// The clean case uses a device without FLUSH. The dirty case has a real
// writeback cache and QEMU blkdebug reports EIO on the first barrier.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sys/syscall.h>
#include <unistd.h>

int main(void) {
#ifdef DIRTY
  int fd = open("/transient", O_CREAT | O_EXCL | O_RDWR, 0600);
  if (fd < 0 || write(fd, "dirty", 5) != 5 || close(fd))
    return 1;
  const int expected = EIO;
  static const char label[] = "TEST_IO_EIO\n";
#else
  const int expected = EOPNOTSUPP;
  static const char label[] = "TEST_IO_UNSUPPORTED\n";
#endif
  errno = 0;
  if (syscall(SYS_sync) != -1 || errno != expected)
    return 2;
  return write(1, label, sizeof label - 1) != sizeof label - 1;
}
