#define _GNU_SOURCE
#include <errno.h>
#include <stddef.h>
#include <pthread.h>
#include <stdio.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <unistd.h>
#include "abi.h"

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
    printf("GLENDA_GLIBC_RSEQ_PASS %s size=%u\n", gnu_get_libc_version(), __rseq_size);
}
