// Keep both slots busy. Every worker must observe its own Linux tid and
// count each increment exactly once even when a queued grant is withdrawn.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { N = 6, ROUNDS = 192 };
static atomic_uint ready, gate, nstep[N], narrow, restored, masks;
static volatile sig_atomic_t signalled;
static void handle(int sig) { signalled = sig; }
static _Thread_local uint64_t cookie;

static void *work(void *arg) {
    unsigned i = (uintptr_t)arg;
    long tid = syscall(SYS_gettid);
    cookie = 0xc0100000 + i;
    atomic_fetch_add(&ready, 1);
    while (!atomic_load(&gate))
        if (syscall(SYS_futex, &gate, 128, 0, NULL, NULL, 0) < 0 &&
            errno != EAGAIN && errno != EINTR) _exit(20);
    for (unsigned n = 0; n < ROUNDS; n++) {
        unsigned cpu = 9;
        unsigned long mask = 0;
        if (syscall(SYS_getcpu, &cpu, NULL, NULL) || cpu > 1 ||
            syscall(SYS_gettid) != tid || cookie != 0xc0100000 + i) _exit(21);
        atomic_fetch_or(&masks, 1U << cpu);
        if (cpu == TARGET && !atomic_load(&narrow))
            for (volatile unsigned j = 0; j < 1000000; j++) {}
        if (syscall(SYS_sched_getaffinity, 0, sizeof(mask), &mask) != sizeof(mask))
            _exit(22);
        if (mask == (3U ^ (1U << TARGET))) {
            atomic_fetch_add(&narrow, 1);
        } else if (mask == 3) {
            if (atomic_load(&narrow)) atomic_fetch_add(&restored, 1);
        } else _exit(23);
        if (atomic_fetch_add(&nstep[i], 1) != n || sched_yield()) _exit(24);
    }
    return arg;
}
int main(void) {
    pthread_t workers[N];
    if (signal(SIGUSR1, handle) == SIG_ERR) return 2;
    for (uintptr_t i = 0; i < N; i++)
        if (pthread_create(&workers[i], NULL, work, (void *)i)) return 3;
    while (atomic_load(&ready) < N) sched_yield();
    atomic_store(&gate, 1);
    if (syscall(SYS_futex, &gate, 129, N, NULL, NULL, 0) < 0) return 4;
    while (!atomic_load(&narrow))
        if (atomic_load(&nstep[0]) == ROUNDS || sched_yield()) return 5;
    if (raise(SIGUSR1) || signalled != SIGUSR1) return 6;
    for (uintptr_t i = 0; i < N; i++) {
        void *result;
        if (pthread_join(workers[i], &result) || result != (void *)i ||
            atomic_load(&nstep[i]) != ROUNDS) return 7;
    }
    if (atomic_load(&masks) != 3 || !atomic_load(&restored)) return 8;
    static const char msg[] = "SMP_CYCLE_LOAD threads=6 steps=1152 futex=ok signal=ok tls=ok\n";
    return write(1, msg, sizeof(msg)-1) == sizeof(msg)-1 ? 0 : 9;
}
