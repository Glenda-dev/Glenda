// Test-only checkpoints in real libc calls. The pipe authority has accepted
// a prefix when write is stopped. Transfer via the existing saved readv.
#include <errno.h>
#include <fcntl.h>
#include <string.h>
#include <sys/epoll.h>
hidden void glenda_test_pipe(void);
static int prefix_writer = -1, original_tcp;
static unsigned char bytes[9196], result[8192];

static void prefix_stop(int fd, size_t count, ssize_t accepted) {
  if (fd != prefix_writer || count != 5000)
    return;
  if (accepted != 3996)
    __builtin_trap();
  static const char before[] = "GLENDA:LIBC prefix write 3996 pending\n";
  write(1, before, sizeof before - 1);
  glenda_test_pipe();
  // The host withholds the TCP suffix until A and its adapter have exited.
  // Wait only for readiness so WAITALL still owns the next receive.
  int set = epoll_create1(EPOLL_CLOEXEC);
  struct epoll_event event = {.events = EPOLLIN, .data.fd = original_tcp};
  if (set < 0 || epoll_ctl(set, EPOLL_CTL_ADD, original_tcp, &event) ||
      epoll_wait(set, &event, 1, -1) != 1 || event.data.fd != original_tcp ||
      !(event.events & EPOLLIN) || close(set))
    __builtin_trap();
}

hidden void glenda_prefix_write(int tcp) {
  if (prefix_writer != -1)
    return;
  int ends[2];
  if (pipe2(ends, O_NONBLOCK | O_CLOEXEC))
    __builtin_trap();
  prefix_writer = ends[1];
  original_tcp = tcp;
  for (unsigned i = 0; i < sizeof bytes; i++)
    bytes[i] = (i * 13 + 17) % 251;
  if (write(ends[1], bytes, 4196) != 4196 ||
      write(ends[1], bytes + 4196, 4096) != -1 || errno != EAGAIN ||
      write(ends[1], bytes + 4196, 5000) != 3996 ||
      read(ends[0], result, sizeof result) != sizeof result ||
      memcmp(result, bytes, sizeof result) ||
      read(ends[0], result, 1) != -1 || errno != EAGAIN ||
      write(ends[1], bytes + 8192, 1004) != 1004 || close(ends[1]) ||
      read(ends[0], result, sizeof result) != 1004 ||
      memcmp(result, bytes + 8192, 1004) ||
      read(ends[0], result, 1) || close(ends[0]))
    __builtin_trap();
  static const char after[] = "GLENDA:LIBC prefix write 4196+3996 then 1004 eof\n";
  write(1, after, sizeof after - 1);
}
