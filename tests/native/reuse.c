// Exercise more logical generations than hardware slots or saved receipts.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <unistd.h>

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t ready = PTHREAD_COND_INITIALIZER;
static _Thread_local int marker = 42;
static pid_t ids[320];
static int count, calls;

static void *cycle(void *arg) {
  pthread_mutex_lock(&lock);
  ids[count++] = marker == 42 ? gettid() : -1;
  ++marker;
  pthread_cond_signal(&ready);
  pthread_mutex_unlock(&lock);
  return arg;
}
static void *quota(void *arg) {
  pthread_mutex_lock(&lock);
  ++calls;
  pthread_mutex_unlock(&lock);
  return arg;
}

int main(void) {
  pthread_t t, pool[64];
  void *out;
  for (int i = 0; i < 320; ++i) {
    void *expected = (void *)(uintptr_t)(i + 1);
    if (pthread_create(&t, 0, cycle, expected))
      return 11;
    if (i < 160) {
      if (pthread_join(t, &out) || out != expected)
        return 12;
    } else {
      if (pthread_detach(t))
        return 13;
      pthread_mutex_lock(&lock);
      while (count <= i)
        pthread_cond_wait(&ready, &lock);
      pthread_mutex_unlock(&lock);
    }
    if (ids[i] <= 0 || ids[i] == gettid() || ids[i] > 0x3ffffffe)
      return 14;
    for (int j = 0; j < i; ++j)
      if (ids[i] == ids[j])
        return 15;
  }
  if (write(1, "Glenda reuse 160+160 ok\n", 24) != 24)
    return 16;
  int n = 0;
  pthread_mutex_lock(&lock);
  for (; n < 64; ++n) {
    int r = pthread_create(&pool[n], 0, quota, &pool[n]);
    if (r == EAGAIN)
      break;
    if (r)
      return 17;
  }
  if (!n || n >= 64 || calls)
    return 18;
  pthread_mutex_unlock(&lock);
  for (int i = 0; i < n; i++)
    if (pthread_join(pool[i], &out) || out != &pool[i])
      return 19;
  if (calls != n || pthread_create(&t, 0, quota, &pool) ||
      pthread_join(t, &out) || out != &pool || calls != n + 1)
    return 20;
  return 0;
}
