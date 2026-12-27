// Write a regular file, synchronize it twice and check the final contents.
// The test host independently reads the unmounted image using debugfs.
#include <fcntl.h>
#include <string.h>
#include <unistd.h>

int main(void) {
  char page[4096], saved[4096];
  int fd = open("/io-proof", O_CREAT | O_EXCL | O_RDWR, 0600);
  if (fd < 0)
    return 1;
  for (int j = 0; j < 2; j++) {
    memset(page, 'A' + j, sizeof page);
    if (lseek(fd, 0, SEEK_SET) != 0 || write(fd, page, sizeof page) != sizeof page)
      return 2;
    sync();
  }
  if (lseek(fd, 0, SEEK_SET) != 0 || read(fd, saved, sizeof saved) != sizeof saved ||
      memcmp(saved, page, sizeof page) || close(fd))
    return 3;
  static const char ok[] = "TEST_IO_RELOADED\n";
  return write(1, ok, sizeof ok - 1) != sizeof ok - 1;
}
