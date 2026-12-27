// Preserve a selected PEEK snapshot until after a nested WAITALL has
// consumed the actual stream. The application buffer remains untouched.
#include <string.h>
static ssize_t prefix_peek(int fd, unsigned char *buf, size_t len) {
  unsigned char snapshot[9] = {0}, all[9] = {0}, zero[9] = {0};
  if (len != sizeof snapshot)
    __builtin_trap();
  ssize_t n = socketcall_cp(recvfrom, fd, snapshot, len, MSG_PEEK, 0, 0);
  if (n < 0)
    return n;
  if (n != 3 || memcmp(snapshot, "abc", 3) || memcmp(buf, zero, len) ||
      fcntl(fd, F_SETFL, 0))
    __builtin_trap();
  static const char before[] = "GLENDA:LIBC S10 peek=3 pending\n";
  write(1, before, sizeof before - 1);
  if (recv(fd, all, len, MSG_WAITALL) != len || memcmp(all, "abcdefghi", len) ||
      memcmp(buf, zero, len) || memcmp(snapshot, "abc", 3))
    __builtin_trap();
  static const char after[] = "GLENDA:LIBC S10 waitall=3+6\n";
  write(1, after, sizeof after - 1);
  memcpy(buf, snapshot, n);
  return n;
}
