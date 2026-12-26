// C10, C11. Use the actual native supervisor, shared mappings, descriptor
// quotas and dynamic loader, including failures before service admission.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
static volatile int *shared;
static int private_copy;
static void done(void) { shared[0]++; }
static void thread_end(void *arg) { shared[1]++; }
static void parent_end(void) {
  static const char msg[] = "Glenda main cleanup ok\n";
  if (write(1, msg, sizeof msg - 1) != sizeof msg - 1)
    _Exit(119);
}
int main(void) {
  shared =
      mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
  if (shared == MAP_FAILED)
    return 105;
  int fd = open("/etc/glenda/services", O_RDONLY);
  int alias = dup(fd);
  if (fd < 0 || alias < 0)
    return 106;
  for (int i = 0; i < 3; i++) {
    shared[0] = shared[1] = 0;
    pid_t child = fork();
    if (child < 0)
      return 107;
    if (!child) {
      private_copy = 42;
      char byte;
      if (read(alias, &byte, 1) != 1 || byte != "ui-"[i] || atexit(done))
        _Exit(118);
      if (i == 0)
        exit(0x1ab);
      if (i == 1)
        _Exit(0x155);
      pthread_cleanup_push(thread_end, 0);
      pthread_exit((void *)33);
      pthread_cleanup_pop(0);
    }
    int wait;
    if (waitpid(child, &wait, 0) != child || !WIFEXITED(wait) ||
        WEXITSTATUS(wait) != (i == 0   ? 171
                              : i == 1 ? 85
                                       : 0))
      return 108 + i;
    if (private_copy || shared[0] != (i != 1) || shared[1] != (i == 2))
      return 111;
    char byte;
    if (read(fd, &byte, 1) != 1 || byte != "nxv"[i])
      return 112;
  }
  if (close(alias) || close(fd) || munmap((void *)shared, 4096))
    return 113;
  if (dlopen("lib-missing.so", RTLD_NOW | RTLD_LOCAL) || !dlerror())
    return 114;
  if (mmap(0, 1UL << 34, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) !=
          MAP_FAILED ||
      errno != ENOMEM)
    return 115;
  int counters[256], used = 0;
  while (used < 256 && (counters[used] = eventfd(0, EFD_NONBLOCK)) >= 0)
    used++;
  if (used == 0 || used == 256 || errno != EMFILE)
    return 116;
  while (used)
    if (close(counters[--used]))
      return 117;
  int recovered = eventfd(0, EFD_NONBLOCK);
  if (recovered < 0 || close(recovered) || atexit(parent_end))
    return 118;
  return 0;
}
