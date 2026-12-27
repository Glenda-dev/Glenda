// Both original waiters are still on this CV when the source is withdrawn.
// One new waiter times out. The other must join the broadcast behind TID 5.
#include <time.h>
extern unsigned glenda_condition_state(void);
static _Atomic int another, timing, timed, extra;

static void *extra_waiter(void *unused) {
  CHECK(!pthread_mutex_lock(&gate));
  NOTE("C4 follower waiting");
  another = 1;
  while (!wakeup)
    CHECK(!pthread_cond_wait(&cv, &gate));
  CHECK(pthread_mutex_lock(&gate) == EDEADLK);
  extra++;
  CHECK(!pthread_mutex_unlock(&gate));
  NOTE("C4 broadcast relocked");
  return NULL;
}

static void timed_waiter(void) {
  while (!another)
    sched_yield();
  CHECK(!pthread_mutex_lock(&gate));
  NOTE("C4 timer waiting");
  struct timespec end;
  CHECK(!clock_gettime(CLOCK_REALTIME, &end));
  end.tv_nsec += 250000000;
  if (end.tv_nsec >= 1000000000) {
    end.tv_sec++;
    end.tv_nsec -= 1000000000;
  }
  timing = 1;
  CHECK(pthread_cond_timedwait(&cv, &gate, &end) == ETIMEDOUT);
  CHECK(pthread_mutex_lock(&gate) == EDEADLK);
  timed++;
  CHECK(!pthread_mutex_unlock(&gate));
  NOTE("C4 timeout relocked");
}

static void transfer_condition(pthread_t holder, pthread_t timer, void *expected) {
  pthread_t follower;
  CHECK(!pthread_create(&follower, NULL, extra_waiter, NULL));
  while (!timing)
    sched_yield();
  CHECK(!pthread_mutex_lock(&gate));
  CHECK(!pthread_cancel(holder));
  while ((glenda_condition_state() & 3) != 3)
    sched_yield();
  CHECK(!cleaned && !timed && !extra && !returned && glenda_condition_state() == 3);
  NOTE("C4 timeout and cancel awaiting mutex");
  wakeup = 1;
  CHECK(!pthread_cond_broadcast(&cv));
  while (!(glenda_condition_state() & 4))
    sched_yield();
  CHECK(!cleaned && !timed && !extra && !returned);
  NOTE("C4 broadcast awaiting mutex");
  CHECK(!pthread_mutex_unlock(&gate));
  void *ret;
  CHECK(!pthread_join(timer, &ret) && ret == expected);
  CHECK(!pthread_join(follower, &ret) && !ret);
  while (!returned || !cleaned)
    sched_yield();
  CHECK(timed == 1 && extra == 1 && cleaned == 1 && glenda_condition_state() == 15);
}
