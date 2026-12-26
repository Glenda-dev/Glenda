#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdlib.h>
#include <unistd.h>

extern unsigned glenda_test_cut(unsigned);
#define CHECK(condition)                                                       \
  do {                                                                         \
    if (!(condition))                                                          \
      _Exit(__LINE__);                                                         \
  } while (0)
#define NOTE(str) write(1, str "\n", sizeof(str))
static volatile sig_atomic_t handled;
static _Atomic unsigned launched;
static int *(*counter)(void);
static _Thread_local unsigned tls = 19;

static void on_signal(int sig) {
  if (sig == SIGUSR1)
    handled++;
}
static void *start(void *p) {
  launched++;
  CHECK(tls == 19 && *counter() == 41);
  *counter() = 61;
  return p;
}
int main(void) {
  const char *lib = "libtlsprobe.so";
  for (unsigned cut = 1; cut <= 2; ++cut) {
    glenda_test_cut(cut);
    CHECK(!dlopen(lib, RTLD_NOW) && dlerror());
    CHECK(glenda_test_cut(0) == (1 | 2 | 8));
    CHECK(!dlopen(lib, RTLD_NOLOAD | RTLD_NOW) && dlerror());
    CHECK(!dlsym(RTLD_DEFAULT, "glenda_counter") && dlerror());
  }
  NOTE("Images before and after stage rolled back");
  glenda_test_cut(3);
  void *h = dlopen(lib, RTLD_NOW | RTLD_LOCAL);
  CHECK(h && glenda_test_cut(0) == 7);
  counter = dlsym(h, "glenda_counter");
  CHECK(counter && *counter() == 41);
  *counter() = 73;
  pthread_t t;
  void *result;
  glenda_test_cut(3);
  CHECK(!pthread_create(&t, 0, start, h));
  CHECK(glenda_test_cut(0) == (16 | 32));
  CHECK(!pthread_join(t, &result) && result == h && launched == 1);
  CHECK(*counter() == 73);
  NOTE("Images and Threads replay once");
  struct sigaction old = {0}, sa = {.sa_handler = on_signal};
  sigemptyset(&sa.sa_mask);
  glenda_test_cut(4);
  CHECK(sigaction(SIGUSR1, &sa, 0) == -1 && errno == EINTR);
  CHECK(glenda_test_cut(0) == 128);
  CHECK(!sigaction(SIGUSR1, 0, &old) && old.sa_handler == SIG_DFL);
  glenda_test_cut(5);
  CHECK(sigaction(SIGUSR1, &sa, 0) == -1 && errno == EIO);
  CHECK(glenda_test_cut(0) == 128);
  CHECK(!sigaction(SIGUSR1, 0, &old) && old.sa_handler == on_signal);
  glenda_test_cut(3);
  CHECK(!kill(getpid(), SIGUSR1));
  CHECK(glenda_test_cut(0) == 64 && handled == 1);
  CHECK(!dlclose(h));
  NOTE("Signals before and after action verified once");
  return 0;
}
