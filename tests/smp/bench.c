// One fixed amount of work per machine configuration. Each worker owns its
// cache-line-aligned sample row. Print only after all measured phases.
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { workers = 8, warmup = 16, samples = 128, batch = 8 };
enum operation { identity, bundle, policy, handoff, phases };
typedef unsigned long u64;
struct row {
    u64 first, last, tid, cpu0, cpu1, waited, woken, again, intr, recheck;
    u64 ns[samples];
} __attribute__((aligned(64)));
struct token {
    atomic_uint next;
} __attribute__((aligned(64)));
static struct row rows[2 * phases][workers];
static struct token pairs[workers / 2];
static u64 wall[2 * phases], probe[samples];
static atomic_uint ready, start;
static unsigned pass, n;
static long uid;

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
static long futex(atomic_uint *p, unsigned op, unsigned value) {
    return syscall(SYS_futex, p, op | 128, value, 0, 0, 0);
}
static void wait_for(atomic_uint *p, unsigned seq, struct row *r) {
    for (;;) {
        unsigned old = atomic_load_explicit(p, memory_order_acquire);
        if (old == seq)
            return;
        if (old > seq)
            _exit(43);
        if (!futex(p, 0, old)) {
            if (r) {
                r->waited++;
                if (atomic_load_explicit(p, memory_order_acquire) != seq)
                    r->recheck++;
            }
        } else if (errno == EAGAIN) {
            if (r)
                r->again++;
        } else if (errno == EINTR) {
            if (r)
                r->intr++;
        } else
            _exit(44);
    }
}
static void *worker(void *arg) {
    unsigned id = (uintptr_t)arg;
    unsigned phase = pass % phases;
    struct row *r = &rows[pass][id];
    *r = (struct row){0};
    long tid = syscall(SYS_gettid);
    if (tid <= 0)
        _exit(45);
    r->tid = tid;
    r->cpu0 = cpu();
    atomic_fetch_add(&ready, 1);
    wait_for(&start, 1, NULL);
    // Throughput includes releasing all producers and gathering their last
    // stamps. No clock read occurs inside that work loop. The independent
    // latency pass has the same payload and one pair of reads per sample.
    r->first = pass < phases ? wall[pass] : now();
    for (unsigned i = 0; i < n; i++) {
        u64 begin = pass < phases ? 0 : now();
        if (phase == handoff) {
            // Each partner takes exactly one turn per sample. Count actual
            // wake receipts separately from a turn already available.
            atomic_uint *p = &pairs[id / 2].next;
            unsigned turn = 2 * i + (id & 1);
            wait_for(p, turn, r);
            atomic_store_explicit(p, turn + 1, memory_order_release);
            long w = futex(p, 1, 1);
            if (w < 0 || w > 1)
                _exit(46);
            r->woken += w;
        } else if (phase == policy) {
            if (syscall(SYS_getuid) != uid)
                _exit(47);
        } else {
            for (unsigned j = 0; j < (phase == bundle ? batch : 1); j++)
                if (syscall(SYS_gettid) != tid)
                    _exit(48);
        }
        if (pass < phases)
            continue;
        u64 end = now();
        if (end < begin)
            _exit(49);
        r->ns[i] = end - begin;
    }
    r->last = now();
    r->cpu1 = cpu();
    return NULL;
}
static void run(unsigned op, unsigned count) {
    pthread_t t[workers];
    pass = op;
    n = count;
    start = ready = 0;
    for (unsigned i = 0; i < workers / 2; i++)
        pairs[i].next = 0;
    for (uintptr_t i = 0; i < workers; i++)
        if (pthread_create(&t[i], NULL, worker, (void *)i))
            _exit(50);
    while (ready != workers)
        sched_yield();
    wall[op] = now();
    atomic_store_explicit(&start, 1, memory_order_release);
    if (futex(&start, 1, INT_MAX) < 0)
        _exit(51);
    for (unsigned i = 0; i < workers; i++)
        if (pthread_join(t[i], NULL))
            _exit(52);
    if (op % phases == handoff)
        for (unsigned i = 0; i < workers / 2; i++)
            if (pairs[i].next != 2 * count)
                _exit(53);
}

// No printf or floating point helpers required on the probe sysroots.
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
    uid = syscall(SYS_getuid);
    if (uid < 0)
        return 55;
    for (unsigned op = 0; op < phases; op++)
        run(op, warmup);
    for (unsigned i = 0; i < samples; i++) {
        u64 a = now(), b = now();
        if (b < a)
            return 56;
        probe[i] = b - a;
    }
    for (unsigned op = 0; op < 2 * phases; op++)
        run(op, samples);
    text("SMP_CLOCK");
    number(warmup);
    number(samples);
    number(batch);
    for (unsigned j = 0; j < samples; j++)
        number(probe[j]);
    flush();
    for (unsigned op = 0; op < 2 * phases; op++)
        for (unsigned i = 0; i < workers; i++) {
            const struct row *r = &rows[op][i];
            text("SMP_ROW");
            number(op);
            number(i);
            number(wall[op]);
            number(r->first);
            number(r->last);
            number(r->tid);
            number(r->cpu0);
            number(r->cpu1);
            number(r->waited);
            number(r->woken);
            number(r->again);
            number(r->intr);
            number(r->recheck);
            if (op >= phases)
                for (unsigned j = 0; j < samples; j++)
                    number(r->ns[j]);
            flush();
        }
    text("SMP_DONE");
    number(workers);
    number(2 * phases);
    number(2 * workers * samples * (batch + 3));
    flush();
    return 0;
}
