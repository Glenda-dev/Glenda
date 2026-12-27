// Concurrent service calls after all pthreads have actually run. Each
// successful sync must publish its own barrier, even on a clean volume.
#include <pthread.h>
#include <stdatomic.h>
#include <unistd.h>

enum { workers = 8, rounds = 6 };
static atomic_int arrived;
static void *worker(void *unused) {
  (void)unused;
  atomic_fetch_add(&arrived, 1);
  while (atomic_load(&arrived) < workers)
    __asm__ volatile("" ::: "memory");
  for (int i = 0; i < rounds; ++i)
    sync();
  return NULL;
}

int main(void) {
  pthread_t threads[workers];
  for (int i = 0; i < workers; ++i)
    if (pthread_create(&threads[i], NULL, worker, NULL))
      return 1;
  for (int i = 0; i < workers; ++i)
    if (pthread_join(threads[i], NULL))
      return 2;
  static const char ok[] = "TEST_IO_CONCURRENT\n";
  return write(1, ok, sizeof ok - 1) != sizeof ok - 1;
}
