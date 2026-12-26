#include <pthread.h>
#include <stdint.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <unistd.h>

static _Thread_local int marker = 17;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cond = PTHREAD_COND_INITIALIZER;
static int ready;
static int counter;
static int done;

static void *work(void *arg) {
  if (marker != 17 || pthread_mutex_lock(&lock))
    return 0;
  marker = 42;
  while (!ready)
    if (pthread_cond_wait(&cond, &lock))
      return 0;
  done = 1;
  if (pthread_mutex_unlock(&lock))
    return 0;
  uint64_t one = 1;
  if (write(counter, &one, 8) != 8)
    return 0;
  return arg;
}

int main(void) {
  int poll = epoll_create1(EPOLL_CLOEXEC);
  counter = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
  if (poll < 0 || counter < 0)
    return 31;
  struct epoll_event event = {.events = EPOLLIN | EPOLLET,
                              .data.u64 = 0x1122334455667788};
  if (epoll_ctl(poll, EPOLL_CTL_ADD, counter, &event))
    return 32;
  pthread_t worker;
  if (pthread_create(&worker, 0, work, &counter))
    return 33;
  if (pthread_mutex_lock(&lock))
    return 34;
  ready = 1;
  if (pthread_cond_signal(&cond) || pthread_mutex_unlock(&lock))
    return 35;
  struct epoll_event receipt;
  if (epoll_wait(poll, &receipt, 1, 5000) != 1 ||
      receipt.data.u64 != event.data.u64)
    return 36;
  uint64_t count;
  if (read(counter, &count, 8) != 8 || count != 1)
    return 37;
  void *result;
  if (pthread_join(worker, &result) || result != &counter || marker != 17 ||
      !done)
    return 38;
  if (close(counter) || close(poll))
    return 39;
  return 0;
}
