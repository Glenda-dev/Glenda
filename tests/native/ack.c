// A blocked directed signal must outlive empty ACK queries until unmask.
// A pending signal must not outlive its thread or attach to a reused slot.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <unistd.h>
typedef unsigned long U;
enum { GENS = 8, PULSES = 12 };
static sigset_t set;
static _Atomic unsigned phase, cleaned, received;
static _Thread_local volatile sig_atomic_t worker;
static _Atomic unsigned bad;
#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x))                                                                  \
      _exit(80 + (__LINE__ % 100));                                            \
  } while (0)
extern long __g_rpc(const char *, unsigned, const void *, unsigned);
static long stale(unsigned old) {
  struct __attribute__((packed)) {
    int pid, tid, sig;
    unsigned kind;
    U data;
    unsigned bytes;
  } msg = {getpid(), old, SIGUSR1, 2, 0, 0};
  return __g_rpc("unix.process", 31, &msg, sizeof msg);
}
static void handler(int sig) {
  if (!worker || sig != SIGUSR1)
    bad = 1;
  ++received;
}
static void clean(void *arg) {
  CHECK((U)arg == 1);
  ++cleaned;
}
static void wait_for(unsigned n) {
  while (phase < n)
    sched_yield();
}
static void *target(void *arg) {
  U generation = (U)arg;
  CHECK(gettid() == (int)(2 + 64 * generation));
  worker = 1;
  sigset_t pending;
  CHECK(sigpending(&pending) == 0 && !sigismember(&pending, SIGUSR1));
  phase = 1;
  wait_for(2);
  CHECK(!received && !bad && sigpending(&pending) == 0 &&
        sigismember(&pending, SIGUSR1));
  CHECK(!pthread_sigmask(SIG_UNBLOCK, &set, 0));
  CHECK(received == 1);
  phase = 3;
  while (received < PULSES + 1)
    sched_yield();
  CHECK(!pthread_sigmask(SIG_BLOCK, &set, 0));
  phase = 4;
  wait_for(5);
  CHECK(received == PULSES + 1 && !bad && sigpending(&pending) == 0 &&
        sigismember(&pending, SIGUSR1));
  if (generation & 1) {
    pthread_cleanup_push(clean, (void *)1);
    phase = 6;
    for (;;) {
      pthread_testcancel();
      sched_yield();
    }
    pthread_cleanup_pop(0);
  }
  return arg;
}
int main(void) {
  struct sigaction sa = {.sa_handler = handler};
  sigemptyset(&set);
  sigaddset(&set, SIGUSR1);
  CHECK(!sigaction(SIGUSR1, &sa, NULL) &&
        !pthread_sigmask(SIG_BLOCK, &set, NULL));
  for (U g = 0; g < GENS; g++) {
    phase = received = 0;
    pthread_t th;
    CHECK(!pthread_create(&th, NULL, target, (void *)g));
    wait_for(1);
    if (g)
      CHECK(stale(2 + 64 * (g - 1)) == -ESRCH);
    CHECK(!pthread_kill(th, SIGUSR1));
    phase = 2;
    wait_for(3);
    for (U i = 1; i <= PULSES; i++) {
      CHECK(received == i && !pthread_kill(th, SIGUSR1));
      while (received == i)
        sched_yield();
    }
    wait_for(4);
    CHECK(!pthread_kill(th, SIGUSR1));
    phase = 5;
    if (g & 1) {
      wait_for(6);
      CHECK(!pthread_cancel(th));
    }
    void *result;
    CHECK(!pthread_join(th, &result) &&
          result == ((g & 1) ? PTHREAD_CANCELED : (void *)g));
    CHECK(cleaned == (g + 1) / 2 && received == PULSES + 1 && !bad);
  }
  static const char done[] =
      "native ack delivered=104 retired=8 stale=7 cancelled=4 joined=8\n";
  return write(1, done, sizeof done - 1) != sizeof done - 1;
}
