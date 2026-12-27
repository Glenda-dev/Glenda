// A nonleader exits the process while other CPUs can still hold grants.
// Mix blocked calls, userspace loops and completions waiting for service.
#define _GNU_SOURCE
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { workers = 2 * CPUS + 1 };
static atomic_uint ready, leader, blocked, gate;
static long parent;

static void *worker(void *arg) {
    unsigned i = (uintptr_t)arg;
    long tid = syscall(SYS_gettid);
    if (tid <= 1 || tid == parent || syscall(SYS_getpid) != parent)
        _exit(11);
    atomic_fetch_add(&ready, 1);
    if (i == 0) {
        while (atomic_load(&leader) == 0 || atomic_load(&blocked) != CPUS) {
            if (syscall(SYS_sched_yield)) _exit(12);
        }
        const char msg[] = "SMP_EXIT sibling ready\n";
        if (write(1, msg, sizeof(msg)-1) != sizeof(msg)-1)
            _exit(13);
        if (syscall(SYS_gettid) != tid)
            _exit(14);
        syscall(SYS_exit_group, 0);
        _exit(15);
    }
    if (i <= CPUS) {
        atomic_fetch_add(&blocked, 1);
        syscall(SYS_futex, &gate, 128, 0, NULL, NULL, 0);
        _exit(16);
    }
    for (;;) {
        if (syscall(SYS_gettid) != tid) _exit(17);
        if (i & 1) syscall(SYS_sched_yield);
    }
}

int main(void) {
    pthread_t th[workers];
    parent = syscall(SYS_getpid);
    if (parent != syscall(SYS_gettid)) return 1;
    for (uintptr_t i = 0; i < workers; ++i)
        if (pthread_create(&th[i], NULL, worker, (void *)i)) return 2;
    while (atomic_load(&ready) != workers)
        if (syscall(SYS_sched_yield)) return 3;
    atomic_store(&leader, 1);
    // The caller of exit_group must revoke this outstanding execution.
    for (;;) __asm__ volatile("" ::: "memory");
}
