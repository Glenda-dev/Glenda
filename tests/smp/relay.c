// A handoff requires both a posted waiter and a WAKE which returns 1.
// The kernel never observes a change of the expected futex value.
#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { workers = 8, warm = 16, samples = 128, passes = 3, retry_limit = 65536 };
enum { wait_private = 128, wake_private = 129 };
typedef unsigned long u64;
struct cell { unsigned value; } __attribute__((aligned(64)));
struct row {
    u64 tid, first, last, cpu0, cpu1, waits, wakes, tries, yields;
    u64 self, peer, ns[samples];
} __attribute__((aligned(64)));
static struct cell cells[workers];
static struct row rows[passes][workers];
static atomic_uint ready, go;
static unsigned pass, count;
static u64 limit, start[passes], probe[samples];
static u64 now(void) {
    struct timespec t;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t) || t.tv_nsec < 0 || t.tv_nsec >= 1000000000)
        _exit(41);
    return (u64)t.tv_sec * 1000000000 + t.tv_nsec;
}
static unsigned cpu(void) {
    unsigned c = ~0u;
    if (syscall(SYS_getcpu, &c, NULL, NULL) || c >= 8)
        _exit(42);
    return c;
}

static void yield_until(u64 end) {
    if (now() >= end || syscall(SYS_sched_yield))
        _exit(43);
}

static void sleep_on(struct row *r, unsigned *self) {
    // A fixed absolute deadline for the entire group. The per-call
    // relative timeout only decreases. No EINTR or timeout earns credit.
    u64 t = now();
    if (t >= limit)
        _exit(44);
    u64 left = limit - t;
    struct timespec timeout = {left / 1000000000, left % 1000000000};
    if (syscall(SYS_futex, self, wait_private, 0, &timeout, 0, 0) != 0)
        _exit(45);
    ++r->waits;
}

static void wake_one(struct row *r, unsigned *peer) {
    for (;;) {
        ++r->tries;
        long result = syscall(SYS_futex, peer, wake_private, 1, 0, 0, 0);
        if (result == 1) {
            ++r->wakes;
            return;
        }
        if (result != 0 || ++r->yields > retry_limit)
            _exit(46);
        yield_until(limit);
    }
}

static void *worker(void *arg) {
    unsigned id = (uintptr_t)arg;
    struct row *r = &rows[pass][id];
    unsigned *self = &cells[id].value, *peer = &cells[id ^ 1].value;
    r->self = (uintptr_t)self;
    r->peer = (uintptr_t)peer;
    long tid = syscall(SYS_gettid);
    if (tid <= 0)
        _exit(47);
    r->tid = tid;
    atomic_fetch_add(&ready, 1);
    while (!atomic_load_explicit(&go, memory_order_acquire))
        yield_until(limit);
    r->cpu0 = cpu();
    r->first = now();
    for (unsigned i = 0; i < count; ++i) {
        u64 before = pass == 2 ? now() : 0;
        if (id & 1) {
            sleep_on(r, self);
            wake_one(r, peer);
        } else {
            wake_one(r, peer);
            sleep_on(r, self);
        }
        if (pass == 2) {
            u64 end = now();
            if (end <= before)
                _exit(48);
            r->ns[i] = end - before;
        }
    }
    r->last = now();
    r->cpu1 = cpu();
    if (r->waits != count || r->wakes != count || r->last >= limit ||
        r->tries != r->wakes + r->yields || *self != 0 || *peer != 0)
        _exit(49);
    return NULL;
}

static void run(unsigned phase) {
    pthread_t thread[workers];
    pass = phase;
    count = pass == 0 ? warm : samples;
    limit = now() + 20000000000UL;
    ready = go = 0;
    for (uintptr_t id = 0; id < workers; ++id)
        if (pthread_create(thread + id, NULL, worker, (void *)id))
            _exit(50);
    while (atomic_load(&ready) != workers)
        yield_until(limit);
    start[pass] = now();
    atomic_store_explicit(&go, 1, memory_order_release);
    for (unsigned id = 0; id < workers; ++id)
        if (pthread_join(thread[id], NULL))
            _exit(51);
}

static char line[4096];
static unsigned pos;
static void text(const char *s) {
    while (*s)
        line[pos++] = *s++;
}
static void number(u64 v) {
    char buf[20];
    unsigned i = 0;
    do {
        buf[i++] = '0' + v % 10;
        v /= 10;
    } while (v);
    line[pos++] = ' ';
    while (i)
        line[pos++] = buf[--i];
}
static void flush(void) {
    line[pos++] = '\n';
    if (write(1, line, pos) != (long)pos)
        _exit(54);
    pos = 0;
}
int main(void) {
    for (unsigned i = 0; i < samples; ++i) {
        u64 before = now(), end = now();
        if (before > end)
            _exit(52);
        probe[i] = end - before;
    }
    for (unsigned p = 0; p < passes; ++p)
        run(p);
    text("RELAY_CLOCK");
    for (unsigned i = 0; i < samples; ++i)
        number(probe[i]);
    flush();
    for (unsigned p = 0; p < passes; ++p) {
        for (unsigned id = 0; id < workers; ++id) {
            struct row *r = &rows[p][id];
            text("RELAY_THREAD");
            u64 values[] = {p, id, id ^ 1, r->tid, r->self, r->peer, r->cpu0, r->cpu1,
                            start[p], r->first, r->last, r->waits, r->wakes, r->tries, r->yields};
            for (unsigned i = 0; i < sizeof values / sizeof *values; ++i)
                number(values[i]);
            if (p == 2)
                for (unsigned i = 0; i < samples; ++i)
                    number(r->ns[i]);
            flush();
        }
    }
    text("RELAY_DONE");
    flush();
    return 0;
}
