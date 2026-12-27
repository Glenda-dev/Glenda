// One static musl process. WORKERS is twice the configured CPU count.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { rounds = 128, wait_private = 128, wake_private = 129 };
static atomic_uint gate, ready, awakened, running, completed, shared;
static atomic_uint step[WORKERS];
static atomic_flag lock = ATOMIC_FLAG_INIT;
static unsigned long tids[WORKERS], cpumasks[WORKERS], directed[WORKERS], owner_sum;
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

static unsigned long affinity(void) {
    unsigned long mask = 0;
    if (syscall(SYS_sched_getaffinity, 0, sizeof(mask), &mask) != sizeof(mask) ||
        !mask || mask >> (WORKERS / 2))
        _exit(25);
    return mask;
}

static unsigned long redirect(unsigned i) {
    unsigned long all = affinity();
    unsigned from = cpu(), to = from;
    if (!(all & (1UL << from)))
        _exit(26);
    // Pick another online CPU, skipping holes in the numbering.
    do { to = (to + 1) % (WORKERS / 2); } while (!(all & (1UL << to)));
    unsigned long one = 1UL << to;
    if (syscall(SYS_sched_setaffinity, 0, sizeof(one), &one) || cpu() != to ||
        affinity() != one)
        _exit(27);
    yield();
    if (cpu() != to || syscall(SYS_gettid) != (long)tids[i] || cookie != 0x41ac0000UL + i)
        _exit(28);
    directed[i] = (from << 8) | to;
    if (syscall(SYS_sched_setaffinity, 0, sizeof(all), &all) || affinity() != all)
        _exit(29);
    return one | (1UL << from);
}

// Exercise both active and queued remote permits. The control thread
// waits for the worker to report its *actual* CPU after each update.
enum { moves = 16 };
static atomic_ulong sibling, request, response;
static unsigned long initial;

static void *follower(void *unused) {
    (void)unused;
    unsigned long tid = syscall(SYS_gettid);
    if (affinity() != initial || (1UL << cpu()) != initial)
        _exit(30);
    atomic_store(&sibling, tid);
    for (unsigned n = 1; n <= moves; ++n) {
        unsigned long msg;
        while (((msg = atomic_load(&request)) >> 8) != n) {
            if (syscall(SYS_gettid) != tid)
                _exit(31);
        }
        if ((1UL << cpu()) != (msg & 255) || affinity() != (msg & 255))
            _exit(32);
        atomic_store(&response, msg);
    }
    return NULL;
}

static void remote(unsigned long all) {
    unsigned i = 0;
    while (!(all & (1UL << i))) ++i;
    initial = 1UL << i;
    if (syscall(SYS_sched_setaffinity, 0, 1, &initial) || affinity() != initial)
        _exit(33);
    pid_t child = fork();
    if (!child) {
        char id[] = {(char)('0'+i), 0};
        char *const argv[] = {"/threads", id, NULL};
        execv(argv[0], argv);
        _exit(34);
    }
    int status = 1;
    if (child < 0 || waitpid(child, &status, 0) != child || status)
        _exit(35);
    pthread_t thread;
    if (pthread_create(&thread, NULL, follower, NULL))
        _exit(36);
    unsigned long tid;
    while (!(tid = atomic_load(&sibling))) yield();
    if (syscall(SYS_sched_setaffinity, 0, sizeof(all), &all))
        _exit(37);
    for (unsigned n = 1; n <= moves; ++n) {
        do { i = (i + 1) % (WORKERS / 2); } while (!(all & (1UL << i)));
        unsigned long one = 1UL << i, observed = 0;
        if (syscall(SYS_sched_setaffinity, tid, sizeof(one), &one) ||
            syscall(SYS_sched_getaffinity, tid, sizeof(observed), &observed) != sizeof(observed) ||
            observed != one || affinity() != all)
            _exit(38);
        unsigned long msg = (n << 8) | one;
        atomic_store(&request, msg);
        while (atomic_load(&response) != msg) yield();
    }
    if (pthread_join(thread, NULL))
        _exit(39);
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
    unsigned long visited = redirect(i);
    // Deliberately use the per-thread kernel ABI. A permit published for
    // another thread in this address space can carry different credentials.
    if (syscall(SYS_setresgid, -1, 1000 + i, -1) ||
        syscall(SYS_setresuid, -1, 2000 + i, -1))
        _exit(41);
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
        if (syscall(SYS_getuid) != 0 || syscall(SYS_getgid) != 0 ||
            syscall(SYS_geteuid) != 2000 + i || syscall(SYS_getegid) != 1000 + i)
            _exit(42);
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

int main(int argc, char **argv) {
    if (argc == 2 && argv[1][0] >= '0' && argv[1][0] <= '7' && !argv[1][1]) {
        unsigned i = argv[1][0] - '0';
        return cpu() == i && affinity() == (1UL << i) ? 0 : 40;
    }
    pthread_t threads[WORKERS];
    pid = syscall(SYS_getpid);
    parent = syscall(SYS_getppid);
    if (pid <= 0 || parent < 0 || syscall(SYS_gettid) != pid)
        return 1;
    unsigned long none = 1UL << 63, allowed = affinity();
    if (syscall(SYS_sched_setaffinity, 0, sizeof(none), &none) != -1 || errno != EINVAL ||
        syscall(SYS_sched_setaffinity, 0, sizeof(none), NULL) != -1 || errno != EFAULT ||
        syscall(SYS_sched_setaffinity, 0, 0, &allowed) != -1 || errno != EINVAL ||
        syscall(SYS_sched_setaffinity, -1, sizeof(allowed), &allowed) != -1 || errno != EINVAL ||
        affinity() != allowed)
        return 9;
    remote(allowed);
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
    if (syscall(SYS_getuid) || syscall(SYS_getgid) ||
        syscall(SYS_geteuid) || syscall(SYS_getegid))
        return 43;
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
    for (unsigned i = 0; i < WORKERS; ++i)
        p = append(p, i ? "," : " affinity=", directed[i]);
    p = append(p, " remote=", atomic_load(&response) >> 8);
    *p++ = '\n';
    return write(1, buf, p-buf) == p-buf ? 0 : 8;
}
