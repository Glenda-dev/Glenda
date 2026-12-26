// Keep a live parent Port while 160 new intermediate owners each create,
// use and shut down a private Port, exceeding provider capacity.
#include <pthread.h>
#include <stdint.h>
#include <unistd.h>
static void *leaf(void *arg) { return arg; }
static void *owner(void *arg) {
  pthread_t child;
  void *value;
  if (pthread_create(&child, 0, leaf, arg) || pthread_join(child, &value) ||
      value != arg)
    return 0;
  return value;
}
int main(void) {
  for (uintptr_t i = 1; i <= 160; i++) {
    pthread_t worker;
    void *result;
    if (pthread_create(&worker, 0, owner, (void *)i))
      return 21;
    if (pthread_join(worker, &result))
      return 22;
    if (result != (void *)i)
      return 23;
  }
  static const char message[] = "Glenda Port generations 160 ok\n";
  return write(1, message, sizeof message - 1) != sizeof message - 1;
}
