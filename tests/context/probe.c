#define _GNU_SOURCE
#include <inttypes.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/wait.h>
#include <unistd.h>

#if defined(__loongarch64)
#include <sys/auxv.h>
#define LANES 128
static unsigned active_lanes;
volatile uint64_t signal_header[2];
#elif defined(__aarch64__)
#define LANES 64
#else
#define LANES 32
#endif

#ifndef __loongarch64
#define active_lanes LANES
#endif

struct state {
    uint64_t lane[LANES];
    uint32_t flags;
#ifdef __aarch64__
    uint32_t control;
#elif defined(__loongarch64)
    uint8_t fcc[8];
#endif
};

volatile sig_atomic_t caught;
struct state poison;
#ifdef __loongarch64
extern void overwrite(int, siginfo_t *, void *);
#else
extern void overwrite(int);
#endif
extern long exercise(const struct state *, struct state *, int);

static void pattern(struct state *s, unsigned role, unsigned round) {
    for (unsigned i = 0; i < LANES; ++i)
        s->lane[i] = UINT64_C(0x9e3779b97f4a7c15) * (1 + i + LANES * (round * 4 + role));
    s->flags = role * 7;
#ifdef __aarch64__
    s->control = role << 22;
#elif defined(__loongarch64)
    s->flags = (role * 7u << 16) | (role << 8);
    for (unsigned i = 0; i < 8; ++i)
        s->fcc[i] = ((role * 71u + round) >> i) & 1;
#elif defined(__x86_64__)
    s->flags |= 0x1f80 | role << 13;
#else
    s->flags |= role << 5;
#endif
}

static int check(unsigned role, unsigned round, int spin) {
    struct state expected, actual = {0};
    pattern(&expected, role, round);
    long result = exercise(&expected, &actual, spin);
    if (spin ? (caught != SIGUSR1 || result < 1000) : result != 0) {
        printf("role=%u round=%u result=%ld caught=%d\n", role, round, result, caught);
        return 1;
    }
    for (unsigned i = 0; i < active_lanes; ++i) {
        if (actual.lane[i] != expected.lane[i]) {
            printf("role=%u round=%u lane=%u expected=%016" PRIx64 " got=%016" PRIx64 "\n",
                   role, round, i, expected.lane[i], actual.lane[i]);
            return 1;
        }
    }
    if (actual.flags != expected.flags
#ifdef __aarch64__
        || actual.control != expected.control
#endif
    ) {
        printf("role=%u round=%u FP control/status mismatch\n", role, round);
        return 1;
    }
#ifdef __loongarch64
    for (unsigned i = 0; i < 8; ++i)
        if (actual.fcc[i] != expected.fcc[i]) return 1;
    if (spin) {
        uint64_t header = active_lanes == 128 ? (UINT64_C(1056)<<32 | 0x41535801)
                                              : (UINT64_C(544)<<32 | 0x53580001);
        if (signal_header[0] != header || signal_header[1] % (active_lanes / 4)) return 1;
        printf("GLENDA_CONTEXT_VECTOR %u\n", active_lanes * 2);
    }
#endif
    if (spin) printf("GLENDA_CONTEXT_SPIN %ld\n", result);
    return 0;
}

int main(void) {
    setbuf(stdout, NULL);
#ifdef __loongarch64
    unsigned long cfg;
    __asm__ volatile ("cpucfg %0, %1" : "=r"(cfg) : "r"(2UL));
    if (!!(cfg & 128) != !!(getauxval(AT_HWCAP) & 32)) return 1;
    active_lanes = (cfg & 128) ? 128 : 64;
    struct sigaction action = {.sa_sigaction = overwrite, .sa_flags = SA_SIGINFO};
#else
    struct sigaction action = {.sa_handler = overwrite};
#endif
    pattern(&poison, 3, 0);
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGUSR1, &action, NULL)) return 1;
    int ready[2];
    if (pipe(ready)) return 1;
    pid_t parent = getpid();
    pid_t child = fork();
    if (child < 0) return 1;
    close(ready[child ? 0 : 1]);
    int failed = 0;
    for (unsigned i = 0; i < 128; ++i)
        if (check(child ? 1 : 2, i, 0)) {
            failed = 1;
            break;
        }
    if (!child) {
        char byte;
        if (read(ready[0], &byte, 1) != 1) _exit(2);
        if (usleep(50000) || kill(parent, SIGUSR1)) _exit(2);
        _exit(failed);
    }
    if (write(ready[1], "x", 1) != 1) return 1;
    failed |= check(1, 128, 1);
    int status;
    if (waitpid(child, &status, 0) != child || status || failed) return 1;
    puts("GLENDA_CONTEXT_PASS");
    return 0;
}
