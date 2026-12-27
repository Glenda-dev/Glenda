// Fixed Linux load. Only the host QEMU CPU count changes across runs.
#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { workers = 8, rounds = 48, iterations = 120000 };
static _Thread_local volatile unsigned long local;
static atomic_uint ready;
static atomic_flag lock = ATOMIC_FLAG_INIT;
static unsigned long visits;
static unsigned long values[workers], tids[workers];

static unsigned long now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t))
        _exit(4);
    return 1000000000ul * t.tv_sec + t.tv_nsec;
}

static void *worker(void *argument) {
    unsigned long i = (uintptr_t)argument;
    unsigned long old, current, cookie = 0x31415900 + i;
    tids[i] = syscall(SYS_gettid);
    local = cookie;
    if (syscall(SYS_arch_prctl, 0x1004, &old) || syscall(SYS_arch_prctl, 0x1001, &local))
        _exit(5);
    atomic_fetch_add(&ready, 1);
    // No system calls until all threads have made progress. Even a single
    // core must preempt this wait to let the other workers start.
    while (atomic_load(&ready) != workers)
        __asm__ volatile("" ::: "memory");
    double sum = (double)i;
    const double step = (double)(i + 1);
    for (int n = 0; n < rounds; ++n) {
        // Keep a different exact floating-point result live across preemption.
        unsigned long count = iterations;
        __asm__ volatile("1: addsd %2,%0; dec %1; jnz 1b"
                         : "+x"(sum), "+r"(count) : "x"(step) : "cc");
        unsigned long gs;
        __asm__ volatile("movq %%gs:0,%0" : "=r"(gs));
        if (gs != cookie || local != cookie)
            _exit(6);
        while (atomic_flag_test_and_set_explicit(&lock, memory_order_acquire))
            __asm__ volatile("" ::: "memory");
        ++visits;
        atomic_flag_clear_explicit(&lock, memory_order_release);
        if ((n & 15) == 15 && (sched_yield() || syscall(SYS_gettid) != tids[i]))
            _exit(7);
    }
    if (syscall(SYS_arch_prctl, 0x1004, &current) || current != (uintptr_t)&local ||
        syscall(SYS_arch_prctl, 0x1001, old) || sum != i + step * iterations * rounds)
        _exit(8);
    values[i] = (unsigned long)sum;
    return NULL;
}

int main(void) {
    pthread_t threads[workers];
    unsigned long total = 0, start = now();
    for (uintptr_t i = 0; i < workers; ++i)
        if (pthread_create(&threads[i], NULL, worker, (void *)i))
            return 1;
    for (unsigned i = 0; i < workers; ++i) {
        if (pthread_join(threads[i], NULL) || !tids[i])
            return 2;
        for (unsigned j = 0; j < i; ++j)
            if (tids[j] == tids[i])
                return 3;
        total += values[i];
    }
    if (visits != workers * rounds)
        return 9;
    printf("SMP_THREADS workers=%u visits=%lu sum=%lu elapsed_ns=%lu\n",
           workers, visits, total, now()-start);
    return 0;
}
