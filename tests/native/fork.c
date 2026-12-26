#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <glenda/fork.h>
#include <pthread.h>
#include <sched.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>

// The probe's only application resources are listed here and checked below.
// libprobe.so intentionally does not declare a recovery contract.
const uint64_t __glenda_fork_contract_v1 = 0x00000001314b4647ULL;
static _Atomic int phase;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static int resource;
static void *worker(void *arg) {
  if (pthread_mutex_lock(&lock))
    return 0;
  phase = 1;
  while (phase == 1)
    sched_yield();
  if (pthread_mutex_unlock(&lock))
    return 0;
  phase = 3;
  for (;;) {
    pthread_testcancel();
    sched_yield();
  }
}
static void *echo(void *p) { return p; }
static int child(pid_t parent) {
  if (getpid() == parent || getppid() != parent)
    return 61;
  void *p = malloc(32), *result = 0;
  if (!p)
    return 62;
  pthread_t t;
  if (pthread_create(&t, 0, echo, p))
    return 63;
  if (pthread_join(t, &result) || p != result)
    return 64;
  free(p);
  void *lib = dlopen("libprobe.so", RTLD_NOW | RTLD_LOCAL);
  if (!lib)
    return 65;
  unsigned (*f)(void) = dlsym(lib, "glenda_probe");
  if (!f || f() != 1 || dlclose(lib))
    return 66;
  static const char msg[] = "Glenda native fork child ok\n";
  return write(1, msg, sizeof msg - 1) == sizeof msg - 1 ? 0 : 67;
}
int main(void) {
  pthread_t t;
  if (pthread_create(&t, 0, worker, 0))
    return 50;
  while (!phase)
    sched_yield();
  if (fork() != -1 || errno != EAGAIN)
    return 51;
  phase = 2;
  while (phase != 3)
    sched_yield();
  uint64_t id;
  if (glenda_fork_register(&resource, sizeof resource, GLENDA_FORK_DENY, 0,
                           &id))
    return 52;
  if (fork() != -1 || errno != ENOTSUP)
    return 53;
  if (glenda_fork_unregister(id) || glenda_fork_unregister(id) != ENOENT)
    return 54;
  pid_t parent = getpid();
  pid_t pid = fork();
  if (pid < 0)
    return 55;
  if (pid == 0)
    _exit(child(parent));
  int status = 0;
  if (waitpid(pid, &status, 0) != pid || !WIFEXITED(status))
    return 56;
  if (WEXITSTATUS(status))
    return WEXITSTATUS(status);
  void *lib = dlopen("libprobe.so", RTLD_NOW | RTLD_LOCAL);
  if (!lib || dlclose(lib))
    return 57;
  if (fork() != -1 || errno != ENOTSUP)
    return 58;
  void *result = 0;
  if (pthread_cancel(t) || pthread_join(t, &result) ||
      result != PTHREAD_CANCELED)
    return 59;
  if (pthread_mutex_trylock(&lock) || pthread_mutex_unlock(&lock) ||
      pthread_mutex_destroy(&lock))
    return 60;
  return 0;
}
