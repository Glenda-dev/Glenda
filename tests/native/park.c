// Four waiters and their owner all block before a timeout, cancellation
// and a two-thread broadcast. Reuse the same slots in the next round.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <time.h>
#include <unistd.h>
typedef unsigned long U;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static unsigned arrivals, release, timeout, cleaned, completed;
#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x))                                                                  \
      _exit(97);                                                               \
  } while (0)
static void cleanup(void *arg) {
  CHECK((U)arg == 1 && pthread_mutex_trylock(&mu) == EBUSY);
  cleaned++;
  CHECK(!pthread_mutex_unlock(&mu));
}
static void *waiter(void *arg) {
  CHECK(!pthread_mutex_lock(&mu));
  arrivals++;
  pthread_cleanup_push(cleanup, arg);
  if ((U)arg == 0) {
    struct timespec limit;
    CHECK(!clock_gettime(CLOCK_REALTIME, &limit));
    limit.tv_nsec += 300000000;
    if (limit.tv_nsec >= 1000000000) {
      limit.tv_nsec -= 1000000000;
      limit.tv_sec++;
    }
    int rc;
    do
      rc = pthread_cond_timedwait(&cv, &mu, &limit);
    while (rc == 0 && !release);
    CHECK(rc == ETIMEDOUT && !release);
    timeout++;
  } else {
    while (!release)
      CHECK(!pthread_cond_wait(&cv, &mu));
    completed++;
  }
  pthread_cleanup_pop(0);
  CHECK(!pthread_mutex_unlock(&mu));
  return arg;
}
int main(void) {
  for (U wave = 0; wave < 2; wave++) {
    arrivals = release = timeout = cleaned = completed = 0;
    pthread_t th[4];
    for (U i = 0; i < 4; i++)
      CHECK(!pthread_create(&th[i], NULL, waiter, (void *)i));
    for (;;) {
      CHECK(!pthread_mutex_lock(&mu));
      int done = arrivals == 4;
      CHECK(!pthread_mutex_unlock(&mu));
      if (done)
        break;
      sched_yield();
    }
    struct timespec pause = {0, 50000000};
    CHECK(!nanosleep(&pause, NULL));
    CHECK(!pthread_mutex_lock(&mu));
    CHECK(!pthread_cancel(th[1]));
    CHECK(!pthread_mutex_unlock(&mu));
    void *r;
    CHECK(!pthread_join(th[1], &r) && r == PTHREAD_CANCELED);
    CHECK(!pthread_join(th[0], &r) && !r);
    CHECK(!pthread_mutex_lock(&mu));
    CHECK(cleaned == 1 && timeout == 1 && !completed);
    release = 1;
    CHECK(!pthread_cond_broadcast(&cv));
    CHECK(!pthread_mutex_unlock(&mu));
    for (U i = 2; i < 4; i++)
      CHECK(!pthread_join(th[i], &r) && r == (void *)i);
    CHECK(completed == 2);
  }
  CHECK(!pthread_cond_destroy(&cv) && !pthread_mutex_destroy(&mu));
  static const char msg[] =
      "native park waves=2 timed=2 cancelled=2 broadcast=4 joined=8\n";
  return write(1, msg, sizeof msg - 1) != sizeof msg - 1;
}
