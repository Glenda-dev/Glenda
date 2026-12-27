#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <unistd.h>

static void *echo(void *arg) { return arg; }

static volatile sig_atomic_t deliveries;
static void receive(int signo) {
  if (signo != SIGUSR1)
    _exit(50);
  if (++deliveries == 1 && kill(getpid(), SIGUSR1))
    _exit(51);
}

int main(void) {
  for (unsigned i = 0; i < 2; ++i) {
    pthread_t thread;
    void *result = 0;
    if (pthread_create(&thread, 0, echo, &i) ||
        pthread_join(thread, &result) || result != &i)
      return 41 + i;
  }
  static const char msg[] = "GLENDA:CONTROL join reused\n";
  if (write(1, msg, sizeof msg - 1) != sizeof msg - 1)
    return 43;
  sigset_t block, original, restored;
  sigemptyset(&block);
  sigaddset(&block, SIGUSR1);
  struct sigaction sa = {.sa_handler = receive};
  if (sigaction(SIGUSR1, &sa, 0) ||
      pthread_sigmask(SIG_BLOCK, &block, &original) ||
      kill(getpid(), SIGUSR1) || deliveries)
    return 44;
  for (int i = 1; i <= 2; ++i) {
    if (sigsuspend(&original) != -1 || errno != EINTR || deliveries != i ||
        pthread_sigmask(SIG_SETMASK, 0, &restored) ||
        sigismember(&restored, SIGUSR1) != 1)
      return 44 + i;
  }
  if (pthread_sigmask(SIG_SETMASK, &original, 0) || deliveries != 2)
    return 47;
  static const char done[] = "GLENDA:SIGNAL handlers=2 masks=2\n";
  return write(1, done, sizeof done - 1) != sizeof done - 1;
}
