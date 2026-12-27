#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <unistd.h>

static _Thread_local volatile unsigned cookie = 17;
static unsigned ready;
static int parent;
static void *worker(void *arg) {
  unsigned id = (uintptr_t)arg;
  if (cookie != 17)
    return NULL;
  cookie = 19 + id;
  errno = EDOM;
  __atomic_fetch_or(&ready, 1u << id, __ATOMIC_RELEASE);
  while (__atomic_load_n(&ready, __ATOMIC_ACQUIRE) != 30) {
  }
  uint32_t result = id;
  for (int round = 0; round < 4; round++) {
    for (int i = 0; i < 8000000; i++)
      result = (result ^ i) * 1664525u + 1013904223u;
    if (getpid() != parent || cookie != 19 + id || errno != EDOM)
      return NULL;
  }
  char line[] = "native worker 0 done\n";
  line[14] += id;
  if (write(1, line, sizeof line - 1) != sizeof line - 1)
    return NULL;
  return (void *)(uintptr_t)result;
}
int main(void) {
  parent = getpid();
  pthread_t threads[4];
  static const uint32_t expected[4] = {248287233, 526479362, 3032186883,
                                       561395716};
  for (int i = 0; i < 4; ++i)
    if (pthread_create(threads + i, NULL, worker, (void *)(uintptr_t)(i + 1)))
      return 51;
  for (int i = 0; i < 4; ++i) {
    void *value;
    if (pthread_join(threads[i], &value) || (uintptr_t)value != expected[i])
      return 52;
  }
  static const char line[] = "native joined=4 tls=ok arithmetic=ok\n";
  return cookie != 17 || write(1, line, sizeof line - 1) != sizeof line - 1;
}
