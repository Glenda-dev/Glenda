// Single-image ET_EXEC. Exercise both initialized and zero-filled PT_TLS,
// including a first-thread template larger than musl's inline buffer.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static _Thread_local unsigned cookie = 0x474e4131;
static _Thread_local volatile unsigned char scratch[8193];
static volatile sig_atomic_t handled;
static int constructors;

__attribute__((constructor)) static void init(void) { constructors++; }

static void handler(int sig) {
  if (sig == SIGUSR1 && cookie == 17 && scratch[8192] == 32)
    handled++;
  errno = EDOM;
}

static void *worker(void *arg) {
  if (cookie != 0x474e4131 || scratch[0] || scratch[8192] || arg == (void *)&cookie)
    return NULL;
  cookie = 34;
  scratch[8192] = 67;
  errno = EINVAL;
  return arg;
}

int main(int argc, char **argv) {
  if (argc != 1 || strcmp(argv[0], "static") || argv[1] || constructors != 1 ||
      cookie != 0x474e4131 || scratch[0] || scratch[8192])
    return 41;
  cookie = 17;
  scratch[8192] = 32;
  struct sigaction sa = {.sa_handler = handler};
  if (sigaction(SIGUSR1, &sa, NULL))
    return 42;
  errno = ERANGE;
  if (kill(getpid(), SIGUSR1) || handled != 1 || errno != ERANGE)
    return 43;
  pthread_t child;
  void *result = NULL;
  if (pthread_create(&child, NULL, worker, &cookie) ||
      pthread_join(child, &result) || result != &cookie || cookie != 17 ||
      scratch[8192] != 32 || errno != ERANGE)
    return 44;
  // A failed output copy must leave the blocked signal pending. Querying
  // it twice must not consume it. Unblocking delivers it exactly once.
  sigset_t block, old, pending;
  sigemptyset(&block);
  sigaddset(&block, SIGUSR1);
  if (pthread_sigmask(SIG_BLOCK, &block, &old) || sigpending(&pending) ||
      sigismember(&pending, SIGUSR1) || kill(getpid(), SIGUSR1) || handled != 1)
    return 47;
  if (sigpending((sigset_t *)0x1000) != -1 || errno != EFAULT)
    return 48;
  for (int i = 0; i < 2; ++i)
    if (sigpending(&pending) || sigismember(&pending, SIGUSR1) != 1)
      return 49;
  if (pthread_sigmask(SIG_SETMASK, &old, NULL) || handled != 2 ||
      sigpending(&pending) || sigismember(&pending, SIGUSR1))
    return 50;
  char *area = malloc(16384);
  if (!area)
    return 45;
  memset(area, 1, 16384);
  if (area[16383] != 1 || scratch[8192] != 32)
    return 46;
  free(area);
  static const char message[] = "GLENDA:STATIC TLS signal pthread ok\n";
  return write(1, message, sizeof message - 1) != sizeof message - 1;
}
