#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { lanes = 4, page = 4096, span = 2 << 20, turns = 12, samples = 6 };
struct gate { atomic_uint ready, start; };
static struct gate *gate;
static volatile unsigned char *arena;

static void check(int ok, int error) {
    if (!ok) _exit(error);
}

static uint64_t now(void) {
    struct timespec t;
    check(clock_gettime(CLOCK_MONOTONIC, &t) == 0, 11);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void emit(int mode, int sample, uint64_t ns) {
    char buf[64] = "VM_PUBLISH 0 0 ";
    buf[11] += mode;
    buf[13] += sample;
    char tmp[24];
    unsigned k = 0, n = 15;
    do {
        tmp[k++] = '0' + ns % 10;
        ns /= 10;
    } while (ns);
    while (k) buf[n++] = tmp[--k];
    buf[n++] = '\n';
    check(write(1, buf, n) == n, 12);
}

static void *map(void *where, size_t length, int flags) {
    void *p = mmap(where, length, PROT_READ | PROT_WRITE,
                   flags | MAP_ANONYMOUS | (where ? MAP_FIXED : 0), -1, 0);
    check(p != MAP_FAILED && (!where || p == where), 13);
    return p;
}

static void edit(volatile unsigned char *p, unsigned lane, unsigned count) {
    for (unsigned gen = 1; gen <= count; ++gen) {
        map((void *)p, span, MAP_PRIVATE);
        check(!p[0] && !p[span - page], 14);
        const unsigned mark = 32 * (lane + 1) + gen;
        p[0] = mark;
        p[span - page] = mark + 1;
        // First change a real alias. Then repeat on read-only and untouched
        // pages before restoring write permission and checking both ends.
        check(!mprotect((void *)p, 32 * page, PROT_READ), 15);
        check(!mprotect((void *)p, 64 * page, PROT_READ), 16);
        check(p[0] == mark && !p[page], 17);
        check(!mprotect((void *)p, 64 * page, PROT_READ | PROT_WRITE), 18);
        p[0] += 1;
        check(p[0] == mark + 1 && p[span - page] == mark + 1, 19);
    }
}

static void *worker(void *arg) {
    unsigned lane = (uintptr_t)arg;
    atomic_fetch_add(&gate->ready, 1);
    while (!atomic_load(&gate->start)) sched_yield();
    edit(arena + lane * span, lane, turns);
    return NULL;
}

static void batch(unsigned mode, unsigned sample) {
    pid_t pids[lanes];
    pthread_t threads[lanes];
    atomic_store(&gate->start, 0);
    atomic_store(&gate->ready, 0);
    arena = map(NULL, lanes * span, MAP_PRIVATE);
    for (int i = 0; i < lanes; ++i) arena[i * span] = 0xa1 + i;
    for (uintptr_t i = 0; i < lanes; ++i) {
        if (!mode) {
            check(!pthread_create(&threads[i], NULL, worker, (void *)i), 20);
        } else {
            pid_t pid = fork();
            check(pid >= 0, 21);
            if (!pid) {
                check(arena[i * span] == 0xa1 + i, 22);
                arena[i * span] ^= 0xff;
                if (mode == 2) {
                    atomic_fetch_add(&gate->ready, 1);
                    while (!atomic_load(&gate->start)) sched_yield();
                    execl("/vm-publish", "vm-publish", "load", NULL);
                    _exit(23);
                }
                worker((void *)i);
                _exit(0);
            }
            pids[i] = pid;
        }
    }
    while (atomic_load(&gate->ready) != lanes) sched_yield();
    uint64_t start = now();
    atomic_store(&gate->start, 1);
    for (int i = 0; i < lanes; ++i) {
        if (!mode) {
            check(!pthread_join(threads[i], NULL), 24);
        } else {
            int status = -1;
            check(waitpid(pids[i], &status, 0) == pids[i] && !status, 25);
        }
        check(arena[i * span] == (mode ? 0xa1 + i : 32 * (i + 1) + turns + 1), 26);
    }
    uint64_t end = now();
    check(end > start, 27);
    emit(mode, sample, end - start);
    check(!munmap((void *)arena, lanes * span), 28);
}

int main(int argc, char **argv) {
    if (argc == 2 && argv[1][0] == 'l') {
        arena = map(NULL, span, MAP_PRIVATE);
        edit(arena, 0, turns);
        return 0;
    }
    gate = map(NULL, page, MAP_SHARED);
    for (int i = 0; i < samples; ++i)
        for (int j = 0; j < 3; ++j)
            batch(i % 2 ? 2 - j : j, i);
    check(!munmap(gate, page), 29);
    return 0;
}
