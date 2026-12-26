#define _GNU_SOURCE
#include <inttypes.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/wait.h>
#include <unistd.h>

#if defined(__aarch64__) || defined(__loongarch64)
#define LANES 64
#else
#define LANES 32
#endif

struct state {
    uint64_t lane[LANES];
    uint32_t flags;
#ifdef __aarch64__
    uint32_t control;
#endif
};

volatile sig_atomic_t caught;
struct state poison;
extern void overwrite(int);
extern long exercise(const struct state *, struct state *, int);

static void pattern(struct state *s, unsigned role, unsigned round) {
    for (unsigned i = 0; i < LANES; ++i)
        s->lane[i] = UINT64_C(0x9e3779b97f4a7c15) * (1 + i + 64 * (round * 4 + role));
    s->flags = role * 7;
#ifdef __aarch64__
    s->control = role << 22;
#elif defined(__loongarch64)
    s->flags = (role * 7u << 16) | (role << 8);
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
    for (unsigned i = 0; i < LANES; ++i) {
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
    if (spin) printf("GLENDA_CONTEXT_SPIN %ld\n", result);
    return 0;
}

int main(void) {
    setbuf(stdout, NULL);
    pattern(&poison, 3, 0);
    struct sigaction action = {.sa_handler = overwrite};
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
