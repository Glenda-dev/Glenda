// Single-machine portions of C2-C5, C8 and C9. C6/C7 run separately.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdint.h>
#include <sys/eventfd.h>
#include <unistd.h>

static pthread_mutex_t lock;
static pthread_cond_t cond = PTHREAD_COND_INITIALIZER;
static pthread_once_t once = PTHREAD_ONCE_INIT;
static pthread_key_t key;
static _Atomic int phase;
static int dtors, cleanup, attempts;
static volatile sig_atomic_t deliveries;

static void wait_phase(int n) {
  while (phase != n)
    sched_yield();
}
static void destructor(void *p) {
  if (++dtors == 1)
    pthread_setspecific(key, p);
}
static void clean(void *arg) {
  if (arg == &lock && pthread_mutex_trylock(&lock) == EBUSY &&
      !pthread_mutex_unlock(&lock))
    cleanup++;
}
static void init(void) {
  if (++attempts == 1) {
    phase = 1;
    for (;;) {
      pthread_testcancel();
      sched_yield();
    }
  }
}
static void *initialize(void *unused) {
  errno = ECHILD;
  if (pthread_setspecific(key, &once))
    return 0;
  pthread_once(&once, init);
  return 0;
}
static void *wrong_owner(void *unused) {
  return (void *)(uintptr_t)pthread_mutex_unlock(&lock);
}
static void *sleeper(void *unused) {
  if (pthread_mutex_lock(&lock))
    return 0;
  pthread_cleanup_push(clean, &lock);
  phase = 2;
  for (;;)
    pthread_cond_wait(&cond, &lock);
  pthread_cleanup_pop(1);
  return 0;
}
static void *hold(void *arg) {
  phase = 3;
  while (phase != 5)
    sched_yield();
  return arg;
}
static void *joiner(void *arg) {
  phase = 4;
  pthread_join(*(pthread_t *)arg, 0);
  return 0;
}
static void *detached(void *arg) {
  phase = 6;
  return arg;
}
static int released;
static _Atomic int sleepers;
static void *contender(void *arg) {
  if (pthread_mutex_lock(&lock))
    return 0;
  pthread_cleanup_push(clean, &lock);
  ++sleepers;
  while (!released)
    pthread_cond_wait(&cond, &lock);
  pthread_cleanup_pop(0);
  if (pthread_mutex_unlock(&lock))
    return 0;
  return arg;
}
static int condition_races(void) {
  pthread_t a, b;
  void *r;
  for (int cancel = 0; cancel < 2; cancel++) {
    released = 0;
    sleepers = 0;
    if (pthread_create(&a, 0, contender, &a))
      return 1;
    while (sleepers < 1)
      sched_yield();
    if (pthread_create(&b, 0, contender, &b))
      return 2;
    while (sleepers < 2)
      sched_yield();
    if (pthread_mutex_lock(&lock))
      return 3;
    if (cancel) {
      if (pthread_cancel(b) || pthread_cond_signal(&cond))
        return 4;
    } else if (pthread_cond_broadcast(&cond))
      return 5;
    released = 1;
    if (pthread_mutex_unlock(&lock))
      return 6;
    if (pthread_join(a, &r) || r != &a)
      return 7;
    if (pthread_join(b, &r) || r != (cancel ? PTHREAD_CANCELED : (void *)&b))
      return 8;
  }
  return cleanup == 2 ? 0 : 9;
}
static pthread_t receiver;
static volatile sig_atomic_t nested, queued;
static void *deliver(void *unused) {
  // Target an already suspended thread, not the process as a whole.
  usleep(5000);
  return (void *)(uintptr_t)pthread_kill(receiver, SIGUSR1);
}
static void handler(int sig) {
  if (sig == SIGUSR1) {
    deliveries++;
    if (nested && !queued) {
      queued = 1;
      if (kill(getpid(), SIGUSR1))
        queued = -1;
    }
  }
}
int main(void) {
  pthread_t t, j;
  void *result;
  if (pthread_key_create(&key, destructor))
    return 81;
  errno = ERANGE;
  if (pthread_create(&t, 0, initialize, 0))
    return 82;
  wait_phase(1);
  if (pthread_cancel(t) || pthread_join(t, &result) ||
      result != PTHREAD_CANCELED)
    return 83;
  if (dtors != 2 || errno != ERANGE || pthread_getspecific(key) ||
      pthread_once(&once, init) || attempts != 2)
    return 84;
  pthread_mutexattr_t attr;
  if (pthread_mutexattr_init(&attr) ||
      pthread_mutexattr_settype(&attr, PTHREAD_MUTEX_ERRORCHECK) ||
      pthread_mutex_init(&lock, &attr))
    return 85;
  if (pthread_mutex_lock(&lock) || pthread_mutex_lock(&lock) != EDEADLK)
    return 86;
  if (pthread_create(&t, 0, wrong_owner, 0) || pthread_join(t, &result) ||
      (uintptr_t)result != EPERM || pthread_mutex_unlock(&lock))
    return 87;
  if (pthread_create(&t, 0, sleeper, 0))
    return 88;
  wait_phase(2);
  if (pthread_mutex_lock(&lock) || pthread_cancel(t) ||
      pthread_mutex_unlock(&lock))
    return 89;
  if (pthread_join(t, &result) || result != PTHREAD_CANCELED || cleanup != 1)
    return 90;
  int race = condition_races();
  if (race)
    return 140 + race;
  if (pthread_create(&t, 0, hold, &once))
    return 91;
  wait_phase(3);
  if (pthread_create(&j, 0, joiner, &t))
    return 92;
  wait_phase(4);
  sched_yield();
  if (pthread_detach(t) != EINVAL || pthread_cancel(j) ||
      pthread_join(j, &result) || result != PTHREAD_CANCELED)
    return 93;
  phase = 5;
  if (pthread_join(t, &result) || result != &once)
    return 94;
  if (pthread_create(&t, 0, detached, &once))
    return 95;
  wait_phase(6);
  if (pthread_detach(t))
    return 96;
  struct sigaction sa = {.sa_handler = handler};
  sigset_t sigs, orig, after;
  sigemptyset(&sigs);
  sigaddset(&sigs, SIGUSR1);
  if (sigaction(SIGUSR1, &sa, 0) || pthread_sigmask(SIG_BLOCK, &sigs, &orig) ||
      kill(getpid(), SIGUSR1) || deliveries)
    return 97;
  if (sigsuspend(&orig) != -1 || errno != EINTR || deliveries != 1)
    return 98;
  receiver = pthread_self();
  nested = 1;
  if (pthread_create(&t, 0, deliver, 0))
    return 150;
  if (sigsuspend(&orig) != -1 || errno != EINTR || deliveries != 2 ||
      queued != 1)
    return 151;
  if (pthread_join(t, &result) || result || deliveries != 2)
    return 152;
  if (sigsuspend(&orig) != -1 || errno != EINTR || deliveries != 3)
    return 153;
  if (pthread_sigmask(SIG_SETMASK, &orig, &after) ||
      !sigismember(&after, SIGUSR1))
    return 99;
  for (int semaphore = 0; semaphore < 2; semaphore++) {
    int fd = eventfd(0, EFD_NONBLOCK | (semaphore ? EFD_SEMAPHORE : 0)),
        alias = dup(fd);
    uint64_t n = 1;
    if (fd < 0 || alias < 0 || write(fd, &n, 8) != 8 ||
        write(alias, &n, 8) != 8)
      return 100;
    if (read(alias, &n, 8) != 8 || n != (semaphore ? 1 : 2))
      return 101;
    if (semaphore && (read(fd, &n, 8) != 8 || n != 1))
      return 102;
    if (read(fd, &n, 8) != -1 || errno != EAGAIN || close(alias) || close(fd))
      return 103;
  }
  if (pthread_cond_destroy(&cond) || pthread_key_delete(key) ||
      pthread_mutex_destroy(&lock))
    return 104;
  return 0;
}
