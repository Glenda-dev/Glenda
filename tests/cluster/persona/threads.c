// Linux Persona pthread probe. No direct device access or privileged syscalls.
#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <unistd.h>
#ifdef FABRIC
#include <sys/mman.h>
#include <fcntl.h>
static atomic_uint *external;
static int fd;
static void *map(size_t size) {
    return mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
}
#endif

enum { workers = 4, iterations = 256 };
static _Thread_local unsigned marker = 0x1234;
static pthread_barrier_t rendezvous;
static atomic_uint counter;
static struct worker {
    unsigned index;
    long tid;
    uintptr_t tls;
} states[workers];

static void *run(void *arg) {
    struct worker *w = arg;
    int ok = marker == 0x1234;
    w->tid = syscall(SYS_gettid);
    w->tls = (uintptr_t)&marker;
    marker += w->index + 1;
    pthread_barrier_wait(&rendezvous);
    for (unsigned n = 0; n < iterations; n++) {
        atomic_fetch_add_explicit(&counter, 1, memory_order_relaxed);
#ifdef FABRIC
        atomic_fetch_add_explicit(external, 1, memory_order_relaxed);
#endif
        if (n % 32 == 0) sched_yield();
        ok &= marker == 0x1235 + w->index;
    }
    return ok ? w : NULL;
}

int main(void) {
    pthread_t threads[workers];
    long self = syscall(SYS_gettid);
#ifdef FABRIC
    fd = open("/grant", O_RDWR);
    if (fd < 0) return 7;
    if (self != 1) {
        if (map(4096) != MAP_FAILED) return 16;
        puts("PERSONA_MMAP child denied");
        return close(fd);
    }
    if (map(8192) != MAP_FAILED) return 8;
    external = map(4096);
    if (external == MAP_FAILED) return 9;
    if (map(4096) != MAP_FAILED) return 10;
    if (atomic_load(external) != INITIAL_COUNT) return 11;
    char *edge = (char *)external + 4092;
    if (pread(fd, edge, 4, 0) != 4 || edge[0] != 'G' || edge[3] != '1') return 17;
    if (write(1, edge, 4) != 4 || write(1, "\n", 1) != 1) return 18;
    for (int i = 0; i < 4; ++i) edge[i] = 0;
#endif
    if (pthread_barrier_init(&rendezvous, NULL, workers + 1)) return 1;
    for (unsigned n = 0; n < workers; n++) {
        states[n].index = n;
        if (pthread_create(&threads[n], NULL, run, &states[n])) return 2;
    }
    pthread_barrier_wait(&rendezvous);
    for (unsigned n = 0; n < workers; n++) {
        void *v;
        if (pthread_join(threads[n], &v) || v != &states[n]) return 3;
        if (states[n].tid <= 0 || states[n].tid == self ||
            states[n].tls == (uintptr_t)&marker) return 4;
        for (unsigned j = 0; j < n; j++)
            if (states[n].tid == states[j].tid || states[n].tls == states[j].tls)
                return 5;
    }
    if (pthread_barrier_destroy(&rendezvous) || marker != 0x1234 ||
        atomic_load(&counter) != workers * iterations) return 6;
#ifdef FABRIC
    if (atomic_load(external) != INITIAL_COUNT + 1024) return 12;
    if (munmap(external, 4096)) return 13;
    if (map(4096) != MAP_FAILED) return 14;
    if (close(fd)) return 15;
    puts("PERSONA_MMAP checked-revoke-replay");
#endif
    puts("PERSONA_THREADS workers=4 tls=5 joined=4 count=1024");
    return 0;
}
