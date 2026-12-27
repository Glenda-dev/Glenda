// A short wait must displace an existing alarm without retiring either
// long reply. Cancel one long waiter and release the other after timeout.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <time.h>
#include <unistd.h>
typedef unsigned long U;
static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static unsigned arrivals, released, cleaned;
#define CHECK(test)                                                            \
  do {                                                                         \
    if (!(test))                                                               \
      _exit(95);                                                               \
  } while (0)
static U now(clockid_t clock) {
  struct timespec t;
  CHECK(clock_gettime(clock, &t) == 0);
  return (U)t.tv_sec * 1000000000 + t.tv_nsec;
}
static struct timespec after(U ns) {
  U at = now(CLOCK_REALTIME) + ns;
  return (struct timespec){at / 1000000000, at % 1000000000};
}
static void cleanup(void *arg) {
  CHECK((U)arg == 1 && pthread_mutex_trylock(&mu) == EBUSY);
  ++cleaned;
  CHECK(!pthread_mutex_unlock(&mu));
}
static void *wait_long(void *arg) {
  CHECK(!pthread_mutex_lock(&mu));
  struct timespec end = after(1000000000);
  ++arrivals;
  pthread_cleanup_push(cleanup, arg);
  while (!released)
    CHECK(!pthread_cond_timedwait(&cv, &mu, &end));
  pthread_cleanup_pop(0);
  CHECK(!pthread_mutex_unlock(&mu));
  return arg;
}
int main(void) {
  for (U wave = 0; wave < 8; ++wave) {
    pthread_t th[2];
    arrivals = released = cleaned = 0;
    for (U i = 0; i < 2; ++i)
      CHECK(!pthread_create(&th[i], 0, wait_long, (void *)i));
    for (;;) {
      CHECK(!pthread_mutex_lock(&mu));
      if (arrivals == 2)
        break;
      CHECK(!pthread_mutex_unlock(&mu));
      sched_yield();
    }
    // Leave one runnable task while a peer arms the old deadline.
    U target = now(CLOCK_MONOTONIC) + 10000000;
    while (now(CLOCK_MONOTONIC) < target)
      sched_yield();
    U begin = now(CLOCK_MONOTONIC);
    struct timespec end = after(40000000);
    int rc;
    do
      rc = pthread_cond_timedwait(&cv, &mu, &end);
    while (!rc);
    U elapsed = now(CLOCK_MONOTONIC) - begin;
    CHECK(rc == ETIMEDOUT && elapsed >= 40000000 && elapsed < 900000000);
    CHECK(!pthread_cancel(th[1]));
    CHECK(!pthread_mutex_unlock(&mu));
    void *r;
    CHECK(!pthread_join(th[1], &r) && r == PTHREAD_CANCELED);
    CHECK(!pthread_mutex_lock(&mu) && cleaned == 1);
    released = 1;
    CHECK(!pthread_cond_broadcast(&cv));
    CHECK(!pthread_mutex_unlock(&mu));
    CHECK(!pthread_join(th[0], &r) && r == NULL);
  }
  CHECK(!pthread_cond_destroy(&cv) && !pthread_mutex_destroy(&mu));
  static const char msg[] =
      "native alarm earlier=8 cancelled=8 released=8 joined=16\n";
  return write(1, msg, sizeof msg - 1) != sizeof msg - 1;
}
