#include <dlfcn.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>

static _Thread_local int anchor = 11;
static _Atomic int ready, release;
static int *(*counter)(void);
static int *slots[4];

static int verify(int i, int *before) {
  if (before != &anchor || anchor != 11 + i)
    return 1;
  int *p = counter();
  if (!p || *p != 41)
    return 2;
  slots[i] = p;
  *p = 100 + i;
  return counter() != p || *p != 100 + i;
}
static void *worker(void *arg) {
  int i = (int)(uintptr_t)arg;
  anchor += i;
  int *before = &anchor;
  ready++;
  while (!release)
    sched_yield();
  return (void *)(uintptr_t)verify(i, before);
}
int main(void) {
  pthread_t t[3];
  int *before = &anchor;
  for (int i = 1; i <= 2; i++)
    if (pthread_create(t + i - 1, 0, worker, (void *)(uintptr_t)i))
      return 121;
  while (ready < 2)
    sched_yield();
  if (dlopen("missing-object.so", RTLD_NOW) || !dlerror())
    return 122;
  for (int pass = 0; pass < 2; pass++) {
    if (dlopen("libtlslarge.so", RTLD_NOW) || !dlerror() ||
        dlopen("libtlslarge.so", RTLD_NOLOAD | RTLD_NOW) || !dlerror())
      return 130;
    if (dlopen("libunresolved.so", RTLD_LAZY | RTLD_GLOBAL) || !dlerror() ||
        dlsym(RTLD_DEFAULT, "glenda_unresolved") || !dlerror())
      return 131;
    if (anchor != 11 || &anchor != before)
      return 132;
  }
  void *lib = dlopen("libtlsprobe.so", RTLD_NOW | RTLD_LOCAL);
  if (!lib)
    return 123;
  if (dlopen("/lib/libtlsprobe.so", RTLD_NOW | RTLD_NOLOAD) != lib)
    return 133;
  const char *outside[] = {"/tmp/libtlsprobe.so", "./libtlsprobe.so",
                           "/lib//libtlsprobe.so", "/lib/../lib/libtlsprobe.so",
                           "/lib/sub/libtlsprobe.so"};
  for (unsigned i = 0; i < sizeof outside / sizeof *outside; ++i) {
    if (dlopen(outside[i], RTLD_NOW) || !dlerror() ||
        dlopen(outside[i], RTLD_NOW | RTLD_NOLOAD) || !dlerror())
      return 134;
  }
  counter = dlsym(lib, "glenda_counter");
  if (!counter || verify(0, before))
    return 124;
  if (pthread_create(t + 2, 0, worker, (void *)3))
    return 125;
  release = 1;
  for (int i = 0; i < 3; i++) {
    void *result;
    if (pthread_join(t[i], &result) || result)
      return 126;
  }
  for (int i = 0; i < 4; i++)
    for (int j = 0; j < i; j++)
      if (slots[i] == slots[j])
        return 127;
  if (dlclose(lib) || counter() != slots[0] || *counter() != 100)
    return 128;
  lib = dlopen("libtlsprobe.so", RTLD_NOW | RTLD_LOCAL);
  if (!lib || dlsym(lib, "glenda_counter") != (void *)counter ||
      *counter() != 100)
    return 129;
  return dlclose(lib) != 0;
}
