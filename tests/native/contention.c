// Fixed work per participant. Keep serial I/O outside the timed region.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <time.h>
#include <unistd.h>
typedef unsigned long U;
enum { N = 4, ROUNDS = 2, LOCKS = 32, PASSES = 16 };
static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static unsigned ready, done, start, turn, seq, guard;
static volatile unsigned hash;
static U begin, split, end;
struct observation {
  U lock[LOCKS], handoff[PASSES];
  unsigned order[LOCKS], busy, sleeps;
};
static struct observation records[N];
#define CHECK(test)                                                            \
  do {                                                                         \
    if (!(test))                                                               \
      _exit(91);                                                               \
  } while (0)

static U now(void) {
  struct timespec t;
  CHECK(!clock_gettime(CLOCK_MONOTONIC, &t));
  return (U)t.tv_sec * 1000000000 + t.tv_nsec;
}
static void *worker(void *p) {
  U id = (U)p;
  struct observation *r = &records[id];
  CHECK(!pthread_mutex_lock(&mu));
  ready++;
  while (!start)
    CHECK(!pthread_cond_wait(&cv, &mu));
  CHECK(!pthread_mutex_unlock(&mu));
  for (unsigned i = 0; i < LOCKS; i++) {
    U entered = now();
    int rc = pthread_mutex_trylock(&mu);
    if (rc == EBUSY) {
      r->busy++;
      rc = pthread_mutex_lock(&mu);
    }
    CHECK(!rc);
    U acquired = now();
    CHECK(acquired >= entered &&
          !__atomic_exchange_n(&guard, 1, __ATOMIC_ACQ_REL));
    r->lock[i] = acquired - entered;
    r->order[i] = seq++;
    for (unsigned j = 0; j < 8192; j++)
      hash = hash * 1664525u + 1013904223u;
    CHECK(__atomic_exchange_n(&guard, 0, __ATOMIC_ACQ_REL) == 1);
    CHECK(!pthread_mutex_unlock(&mu));
  }
  CHECK(!pthread_mutex_lock(&mu));
  if (++done == N) {
    split = now();
    CHECK(!pthread_cond_broadcast(&cv));
  }
  for (unsigned i = 0; i < PASSES; i++) {
    U entered = now();
    while (done < N || turn % N != id) {
      r->sleeps++;
      CHECK(!pthread_cond_wait(&cv, &mu));
      if (done == N && entered < split)
        entered = split;
    }
    CHECK(turn == i * N + id);
    U acquired = now();
    CHECK(acquired >= entered);
    r->handoff[i] = acquired - entered;
    if (++turn == PASSES * N)
      end = acquired;
    CHECK(!pthread_cond_broadcast(&cv));
  }
  CHECK(!pthread_mutex_unlock(&mu));
  return r;
}
static char line[1024];
static unsigned used;
static void number(U x) {
  char digits[24];
  unsigned n = 0;
  do {
    digits[n++] = '0' + x % 10;
    x /= 10;
  } while (x);
  CHECK(used + n + 2 < sizeof line);
  line[used++] = ' ';
  while (n)
    line[used++] = digits[--n];
}
static void emit(const char *name) {
  unsigned n = 0;
  while (name[n])
    n++;
  CHECK(write(1, name, n) == n);
  line[used++] = '\n';
  CHECK(write(1, line, used) == used);
  used = 0;
}
int main(void) {
  for (unsigned round = 0; round < ROUNDS; round++) {
    pthread_t t[N];
    ready = done = start = turn = seq = hash = 0;
    for (U i = 0; i < N; i++) {
      records[i] = (struct observation){0};
      CHECK(!pthread_create(t + i, NULL, worker, (void *)i));
    }
    for (;;) {
      CHECK(!pthread_mutex_lock(&mu));
      if (ready == N)
        break;
      CHECK(!pthread_mutex_unlock(&mu));
      sched_yield();
    }
    begin = now();
    start = 1;
    CHECK(!pthread_cond_broadcast(&cv));
    CHECK(!pthread_mutex_unlock(&mu));
    for (U i = 0; i < N; i++) {
      void *result = NULL;
      CHECK(!pthread_join(t[i], &result) && result == &records[i]);
    }
    CHECK(done == N && seq == N * LOCKS && turn == N * PASSES &&
          begin < split && split < end);
    number(round);
    number(begin);
    number(split);
    number(end);
    number(hash);
    emit("sync elapsed");
    for (U i = 0; i < N; i++) {
      struct observation *r = &records[i];
      number(round);
      number(i);
      number(r->busy);
      number(r->sleeps);
      for (unsigned j = 0; j < LOCKS; j++) {
        number(r->order[j]);
        number(r->lock[j]);
      }
      for (unsigned j = 0; j < PASSES; j++)
        number(r->handoff[j]);
      emit("sync worker");
    }
  }
  CHECK(!pthread_cond_destroy(&cv) && !pthread_mutex_destroy(&mu));
  static const char msg[] = "native sync locks=256 handoffs=128 joined=8\n";
  return write(1, msg, sizeof msg - 1) != sizeof msg - 1;
}
