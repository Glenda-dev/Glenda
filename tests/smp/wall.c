// Verify Linux wall reads against the ordinary gettimeofday service.
// No user clock page or VDSO assumption. Measure raw syscalls only.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

enum { workers = 4, samples = 512 };
typedef unsigned long u64;
static atomic_uint ready, go;
#ifdef WALL_STACK
#define BUFFER_NAME "stack"
#else
#define BUFFER_NAME "page"
// One small, eager private RW page per worker. A pthread stack can start
// as a guard mapping and carry dirty tracking after its first write.
static unsigned char *outputs;
enum { page_size = 4096 };
#endif
static struct row {
    u64 tid, start, stop, low, high, padding[3];
} rows[workers] __attribute__((aligned(64)));

#define REQUIRE(x) do { if (!(x)) _exit(__LINE__); } while (0)
static u64 ns(struct timespec t) {
    REQUIRE(t.tv_sec >= 0 && t.tv_nsec >= 0 && t.tv_nsec < 1000000000);
    return (u64)t.tv_sec * 1000000000 + t.tv_nsec;
}

static u64 read_clock(long id, void *dest) {
    struct timespec t;
    REQUIRE(syscall(SYS_clock_gettime, id, dest) == 0);
    memcpy(&t, dest, sizeof t);
    return ns(t);
}

static u64 monotonic(void) {
    struct timespec t;
    return read_clock(CLOCK_MONOTONIC, &t);
}

static u64 service(void) {
    struct timeval tv;
    REQUIRE(syscall(SYS_gettimeofday, &tv, NULL) == 0);
    REQUIRE(tv.tv_sec >= 946684800 && tv.tv_usec >= 0 && tv.tv_usec < 1000000);
    return (u64)tv.tv_sec * 1000000000 + tv.tv_usec * 1000;
}

static void bounds(void) {
    unsigned char *p = mmap(NULL, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    REQUIRE(p != MAP_FAILED);
    memset(p, 0x5a, 8192);
    const unsigned offsets[] = {1, 4080, 4081, 4088, 4095, 4096};
    for (unsigned i = 0; i < sizeof offsets / sizeof offsets[0]; ++i) {
        unsigned char *out = p + offsets[i];
        for (int coarse = 0; coarse < 2; ++coarse) {
            memset(out - 1, 0x5a, 18);
            u64 before = service();
            u64 v = read_clock(coarse ? CLOCK_REALTIME_COARSE : CLOCK_REALTIME, out);
            u64 after = service();
            // A native coarse clock can lag by one tick. Glenda uses the same source.
            REQUIRE(before <= v + (coarse ? 100000000UL : 0) && v <= after + 999);
            REQUIRE(out[-1] == 0x5a && out[16] == 0x5a);
        }
    }
    REQUIRE(!mprotect(p + 4096, 4096, PROT_READ));
    REQUIRE(syscall(SYS_clock_gettime, CLOCK_REALTIME, p + 4096) == -1 && errno == EFAULT);
    REQUIRE(syscall(SYS_clock_gettime, CLOCK_REALTIME_COARSE, p + 4088) == -1 && errno == EFAULT);
    REQUIRE(syscall(SYS_clock_gettime, CLOCK_REALTIME, NULL) == -1 && errno == EFAULT);
    REQUIRE(!munmap(p, 8192));
    REQUIRE(syscall(SYS_clock_gettime, CLOCK_REALTIME, p) == -1 && errno == EFAULT);
    struct timespec t = {17, 23};
    for (long id = 32; id <= 64; id += 32)
        REQUIRE(syscall(SYS_clock_gettime, id, &t) == -1 && errno == EINVAL);
    REQUIRE(t.tv_sec == 17 && t.tv_nsec == 23);
    u64 before = service();
    REQUIRE(clock_gettime(CLOCK_REALTIME, &t) == 0);
    REQUIRE(before <= ns(t) && ns(t) <= service() + 999);
}

static void *worker(void *arg) {
    struct row *r = rows + (uintptr_t)arg;
    r->tid = syscall(SYS_gettid);
    atomic_fetch_add(&ready, 1);
    while (!atomic_load(&go))
        sched_yield();
#ifdef WALL_STACK
    struct timespec t;
    void *out = &t;
#else
    void *out = outputs + (uintptr_t)arg * page_size;
#endif
    r->start = monotonic();
    for (unsigned i = 0; i < samples; ++i) {
        u64 v = read_clock(i & 1 ? CLOCK_REALTIME_COARSE : CLOCK_REALTIME, out);
        if (!i || v < r->low)
            r->low = v;
        if (v > r->high)
            r->high = v;
    }
    r->stop = monotonic();
    return NULL;
}

int main(void) {
    _Static_assert(sizeof(struct timespec) == 16, "LP64 required");
    bounds();
#ifndef WALL_STACK
    outputs = mmap(NULL, workers * page_size, PROT_READ | PROT_WRITE,
                   MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    REQUIRE(outputs != MAP_FAILED);
    memset(outputs, 0x5a, workers * page_size);
#endif
    pthread_t th[workers];
    for (uintptr_t i = 0; i < workers; ++i)
        REQUIRE(!pthread_create(th + i, NULL, worker, (void *)i));
    while (atomic_load(&ready) != workers)
        sched_yield();
    u64 before = service(), start = monotonic();
    atomic_store(&go, 1);
    for (unsigned i = 0; i < workers; ++i)
        REQUIRE(!pthread_join(th[i], NULL));
    u64 after = service();
#ifndef WALL_STACK
    REQUIRE(!munmap(outputs, workers * page_size));
#endif
    puts("WALL_BUFFER " BUFFER_NAME);
    for (unsigned i = 0; i < workers; ++i) {
        struct row *r = rows + i;
        REQUIRE(r->low <= r->high && r->high <= after + 999);
        REQUIRE(before <= r->low + 100000000);
        printf("WALL_ROW %u %lu %lu %lu %lu %lu\n", i, r->tid, r->start, r->stop, r->low, r->high);
    }
    printf("WALL_DONE %d %lu %lu %lu\n", workers * samples, before, after, start);
    return 0;
}
