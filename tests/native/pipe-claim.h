// Test-only stop after Take/Save, before ordinary readv scatters any byte.
// The data source remains a real nonblocking pipe at its process authority.
#include <fcntl.h>
#include <sys/uio.h>
#include <unistd.h>

static U pipe_stage;
static unsigned char original[100], destinations[3][128];

static void pipe_saved(U *take, U *event, U *area) {
  if (pipe_stage != 1)
    return;
  pthread_t td = __pthread_self();
  const volatile U *binding = td->g_binding;
  unsigned char untouched[sizeof destinations], saved[32 + 40 + 100];
  memset(untouched, 0xa5, sizeof untouched);
  if (binding[3] != 1 || area[8] != 100 || area[9] || area[10] != 100 ||
      area[11] != 100 || memcmp(area + 17, original, sizeof original) ||
      memcmp(destinations, untouched, sizeof destinations))
    __builtin_trap();
  memcpy(saved, area + 8, sizeof saved);
  static const char msg[] = "GLENDA:LIBC pipe saved 100 delivered 0\n";
  write(1, msg, sizeof msg - 1);
  while (binding[3] == 1)
    if (__g_checkpoint((U)binding, td->g_tid))
      __builtin_trap();
  U replay[8];
  if (__pthread_self() != td || binding[3] != 2 ||
      wait_invoke(1, take, 48, replay, 64) || memcmp(replay, event, 64) ||
      memcmp(saved, area + 8, sizeof saved) ||
      memcmp(destinations, untouched, sizeof destinations))
    __builtin_trap();
  pipe_stage = 2;
}

hidden void glenda_test_pipe(void) {
  if (pipe_stage)
    return;
  int ends[2];
  if (pipe2(ends, O_NONBLOCK | O_CLOEXEC) || ends[0] < 128 || ends[1] < 128)
    __builtin_trap();
  for (unsigned i = 0; i < 100; i++)
    original[i] = i + 1;
  if (write(ends[1], original, 100) != 100 || close(ends[1]))
    __builtin_trap();
  memset(destinations, 0xa5, sizeof destinations);
  struct iovec v[] = {{destinations[0], 64}, {destinations[1], 128},
                      {destinations[2], 64}};
  pipe_stage = 1;
  if (readv(ends[0], v, 3) != 100 || pipe_stage != 2 ||
      readv(ends[0], v, 3) != 0 || close(ends[0]))
    __builtin_trap();
  unsigned char expected[sizeof destinations];
  memset(expected, 0xa5, sizeof expected);
  memcpy(expected, original, 64);
  memcpy(expected + 128, original + 64, 36);
  if (memcmp(expected, destinations, sizeof expected))
    __builtin_trap();
  pipe_stage = 3;
  static const char msg[] = "GLENDA:LIBC pipe delivered 64+36 eof\n";
  write(1, msg, sizeof msg - 1);
}
