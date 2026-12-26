#define _GNU_SOURCE
#include "../rseq/abi.h"
#include <errno.h>
#include <pthread.h>
#include <spawn.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
extern char **environ;

// Use the dynamic loader's public TLS symbols, with no dependency on a
// cross-installed glibc SDK. The Debian runtime supplies every function.
extern const ptrdiff_t __rseq_offset;
extern const unsigned int __rseq_size;
extern const char *gnu_get_libc_version(void);
struct rseq_prefix {
    uint32_t cpu_id_start, cpu_id;
};
static void *check(void *arg) {
    struct rseq_prefix *r = (void *)((char *)__builtin_thread_pointer() + __rseq_offset);
    if (__rseq_size < 20 || r->cpu_id || r->cpu_id_start ||
        syscall(SYS_rseq, r, 32, 0, SIG) != -1 || errno != EBUSY)
        return 0;
    return arg;
}
int main(void) {
    pthread_t t;
    void *r = NULL;
    if (!check(&t))
        return 1;
    if (pthread_create(&t, 0, check, &t))
        return 2;
    if (pthread_join(t, &r) || r != &t)
        return 3;
    pid_t child;
    int status;
    char *argv[] = {"true", NULL};
    if (posix_spawn(&child, "/bin/true", NULL, NULL, argv, environ) ||
        waitpid(child, &status, 0) != child || status)
        return 4;
    if (posix_spawn(&child, "/absent-clone3", NULL, NULL, argv, environ) != ENOENT)
        return 5;
    printf("GLIBC_CLONE3_PASS %s size=%u\n", gnu_get_libc_version(), __rseq_size);
}
