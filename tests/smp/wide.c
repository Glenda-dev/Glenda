// Affinity rotation across every logical CPU, including non-power-of-two sets.
// The main thread participates so the 64-slot Linux Persona can use all slots.
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { max_workers = 64, phases = 2, steps = 16000000 };
static unsigned count;
static atomic_uint gate[phases], executing[phases];
static struct __attribute__((aligned(128))) result {
    unsigned long tid, sums[phases];
    unsigned cpu[phases];
} results[max_workers];

static unsigned long stamp(void) {
    struct timespec value;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &value))
        _exit(10);
    return 1000000000ul * value.tv_sec + value.tv_nsec;
}

static void arrive(atomic_uint *word) {
    if (atomic_fetch_add(word, 1) + 1 == count) {
        if (syscall(SYS_futex, word, 129, INT_MAX, 0, 0, 0) < 0)
            _exit(11);
    } else {
        for (;;) {
            unsigned seen = atomic_load(word);
            if (seen == count)
                return;
            if (syscall(SYS_futex, word, 128, seen, 0, 0, 0) && errno != EAGAIN && errno != EINTR)
                _exit(12);
        }
    }
}

static unsigned current(void) {
    unsigned cpu = UINT_MAX;
    if (syscall(SYS_getcpu, &cpu, NULL, NULL) || cpu >= count)
        _exit(13);
    return cpu;
}

static void *worker(void *arg) {
    unsigned id = (uintptr_t)arg;
    struct result *r = &results[id];
    r->tid = syscall(SYS_gettid);
    for (unsigned round = 0; round < phases; ++round) {
        unsigned target = (id + round) % count;
        unsigned long one = 1ul << target, observed = 0;
        if (syscall(SYS_sched_setaffinity, 0, sizeof one, &one) || current() != target ||
            syscall(SYS_sched_getaffinity, 0, sizeof observed, &observed) != sizeof observed ||
            observed != one)
            _exit(14);
        arrive(&gate[round]);
        if (current() != target || syscall(SYS_gettid) != r->tid)
            _exit(15);
        // Force an interval with all threads runnable, after every
        // affinity change and pending futex reply has taken effect.
        atomic_fetch_add(&executing[round], 1);
        while (atomic_load(&executing[round]) != count)
            __asm__ volatile("" ::: "memory");
        unsigned long sum = id + 1;
        for (unsigned i = 0; i < steps; ++i) {
            sum += target + 1;
            __asm__ volatile("" : "+r"(sum));
        }
        if (current() != target || sum != id + 1ul + steps * (target + 1ul))
            _exit(16);
        r->cpu[round] = target;
        r->sums[round] = sum;
    }
    return arg;
}

int main(void) {
    unsigned long mask = 0;
    if (syscall(SYS_sched_getaffinity, 0, sizeof mask, &mask) != sizeof mask || !mask ||
        (mask & (mask + 1)))
        return 1;
    for (unsigned long v = mask; v; v >>= 1)
        count++;
    pthread_t threads[max_workers];
    unsigned long begin = stamp();
    for (unsigned long i = 1; i < count; ++i)
        if (pthread_create(&threads[i], NULL, worker, (void *)i))
            return 2;
    worker(NULL);
    for (unsigned long i = 1; i < count; ++i) {
        void *got;
        if (pthread_join(threads[i], &got) || (uintptr_t)got != i)
            return 3;
    }
    unsigned long end = stamp();
    for (unsigned i = 0; i < count; ++i) {
        const struct result *r = &results[i];
        printf("SMP_ROTATE %u %lu %u %u %lu %lu\n", i, r->tid, r->cpu[0], r->cpu[1],
               r->sums[0], r->sums[1]);
    }
    printf("SMP_ROTATED %u %lu %u %lu %lu\n", count, mask, steps, begin, end);
    return fflush(stdout) != 0;
}
