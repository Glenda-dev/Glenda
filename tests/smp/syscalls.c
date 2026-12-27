// One static musl process. The runner sets WORKERS to twice the online count.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { rounds = 128, wait_private = 128, wake_private = 129 };
static atomic_uint gate, ready, awakened, running, completed, shared;
static atomic_uint step[WORKERS];
static atomic_flag lock = ATOMIC_FLAG_INIT;
static unsigned long tids[WORKERS], cpumasks[WORKERS], owner_sum;
static _Thread_local volatile unsigned long cookie;
static long pid, parent;

static unsigned long now(void) {
    struct timespec t;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t) ||
        t.tv_sec < 0 || t.tv_nsec < 0 || t.tv_nsec >= 1000000000L)
        _exit(11);
    return (unsigned long)t.tv_sec * 1000000000UL + t.tv_nsec;
}

static unsigned cpu(void) {
    unsigned index = ~0u, node = ~0u;
    if (syscall(SYS_getcpu, &index, &node, NULL) || index >= WORKERS / 2 || node != 0)
        _exit(23);
    return index;
}

static void yield(void) {
    if (syscall(SYS_sched_yield))
        _exit(12);
}

static void *worker(void *arg) {
    unsigned i = (uintptr_t)arg;
    long tid = syscall(SYS_gettid);
    if (tid <= 0 || tid == pid)
        _exit(13);
    tids[i] = tid;
    cookie = 0x41ac0000UL + i;
    atomic_fetch_add(&ready, 1);
    long ret = syscall(SYS_futex, &gate, wait_private, 0, NULL, NULL, 0);
    if (!ret)
        atomic_fetch_add(&awakened, 1);
    else if (errno != EAGAIN)
        _exit(14);
    if (!atomic_load(&gate))
        _exit(15);
    // No syscall in the rendezvous. More threads than CPUs require
    // timer-driven progress before all workers can cross this gate.
    atomic_fetch_add(&running, 1);
    while (atomic_load(&running) != WORKERS)
        __asm__ volatile("" ::: "memory");
    unsigned long start = now(), previous = start;
    unsigned long visited = 1UL << cpu();
    // One uninterrupted arithmetic interval gives each CPU time to preempt
    // real work. Keep it outside the dense syscall loop.
    unsigned long witness = 0;
    for (unsigned k = 0; k < 8000000; ++k) {
        witness += i + 1;
        __asm__ volatile("" : "+r"(witness));
    }
    if (witness != 8000000UL * (i + 1))
        _exit(24);
    for (unsigned n = 0; n < rounds; ++n) {
        // The odd value is owned by this exact continuation across yields.
        // Duplicate or skipped execution cannot commit the round twice.
        unsigned expected = 2*n;
        if (!atomic_compare_exchange_strong(&step[i], &expected, 2*n+1))
            _exit(16);
        if (syscall(SYS_getpid) != pid || syscall(SYS_getppid) != parent)
            _exit(17);
        yield();
        if (syscall(SYS_gettid) != tid || cookie != 0x41ac0000UL + i)
            _exit(18);
        visited |= 1UL << cpu();
        unsigned long sample = now();
        if (sample < previous)
            _exit(19);
        previous = sample;
        unsigned ticket = atomic_fetch_add(&shared, 1);
        if (ticket >= WORKERS * rounds)
            _exit(20);
        while (atomic_flag_test_and_set_explicit(&lock, memory_order_acquire))
            __asm__ volatile("" ::: "memory");
        owner_sum += i + 1;
        atomic_flag_clear_explicit(&lock, memory_order_release);
        expected = 2*n+1;
        if (!atomic_compare_exchange_strong(&step[i], &expected, 2*n+2))
            _exit(21);
    }
    if (previous <= start)
        _exit(22);
    cpumasks[i] = visited;
    atomic_fetch_add(&completed, 1);
    return NULL;
}

// Do not pull binary128 printf helpers into the cross-compiled musl probes.
static char *append(char *p, const char *name, unsigned long value) {
    while (*name) *p++ = *name++;
    char digits[20];
    unsigned n = 0;
    do { digits[n++] = '0' + value % 10; value /= 10; } while (value);
    while (n) *p++ = digits[--n];
    return p;
}

int main(void) {
    pthread_t threads[WORKERS];
    pid = syscall(SYS_getpid);
    parent = syscall(SYS_getppid);
    if (pid <= 0 || parent < 0 || syscall(SYS_gettid) != pid)
        return 1;
    unsigned long start = now();
    for (uintptr_t i = 0; i < WORKERS; ++i)
        if (pthread_create(&threads[i], NULL, worker, (void *)i))
            return 2;
    while (atomic_load(&ready) != WORKERS)
        yield();
    yield();
    atomic_store(&gate, 1);
    long woke = syscall(SYS_futex, &gate, wake_private, WORKERS, NULL, NULL, 0);
    if (woke <= 0 || woke > WORKERS)
        return 3;
    if (syscall(SYS_futex, &gate, wait_private, 0, NULL, NULL, 0) != -1 || errno != EAGAIN)
        return 4;
    for (unsigned i = 0; i < WORKERS; ++i) {
        if (pthread_join(threads[i], NULL) || atomic_load(&step[i]) != 2*rounds)
            return 5;
        for (unsigned j = 0; j < i; ++j)
            if (tids[i] == tids[j])
                return 6;
    }
    unsigned long elapsed = now() - start;
    if (!elapsed || atomic_load(&completed) != WORKERS || atomic_load(&awakened) != woke ||
        atomic_load(&shared) != WORKERS * rounds || owner_sum != rounds * WORKERS * (WORKERS+1)/2)
        return 7;
    char buf[512];
    char *p = append(buf, "SMP_SYSCALLS workers=", WORKERS);
    p = append(p, " rounds=", rounds);
    p = append(p, " visits=", atomic_load(&shared));
    p = append(p, " sum=", owner_sum);
    p = append(p, " woken=", woke);
    p = append(p, " elapsed_ns=", elapsed);
    for (unsigned i = 0; i < WORKERS; ++i)
        p = append(p, i ? "," : " tids=", tids[i]);
    for (unsigned i = 0; i < WORKERS; ++i)
        p = append(p, i ? "," : " masks=", cpumasks[i]);
    *p++ = '\n';
    return write(1, buf, p-buf) == p-buf ? 0 : 8;
}
