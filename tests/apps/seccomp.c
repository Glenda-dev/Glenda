// Linux seccomp_data and classic BPF on the native guest syscall ABI.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
#define FAILS(c, err) CHECK((c) == -1 && errno == (err))
#define ALLOW 0x7fff0000u
#define TRAP 0x00030000u
#define ERRNO 0x00050000u
#define KILL_GROUP 0x80000000u
#if defined(__aarch64__)
#define MACHINE 183
#elif defined(__riscv)
#define MACHINE 243
#elif defined(__x86_64__)
#define MACHINE 62
#elif defined(__loongarch64) || defined(__loongarch__)
#define MACHINE 258
#endif
#define ARCH (0xc0000000u | MACHINE)

struct instruction { uint16_t op; uint8_t yes, no; uint32_t k; };
struct program { uint16_t n; struct instruction *ins; };
#define STMT(op, k) {op, 0, 0, k}
#define MATCH(n, value) STMT(0x20, 0), {0x15, 0, 1, n}, STMT(6, value)
#define PROGRAM(code) {sizeof(code)/sizeof(code[0]), code}
static volatile sig_atomic_t delivered;
static atomic_int stage;

static void handler(int sig, siginfo_t *si, void *ctx)
{
    if (sig == SIGSYS && si->si_code == 1 && si->si_errno == 42
        && si->si_arch == ARCH && si->si_syscall == SYS_getppid
        && si->si_call_addr && ctx)
        delivered = 1;
}

static void *worker(void *unused)
{
    (void)unused;
    atomic_store(&stage, 1);
    while (atomic_load(&stage) == 1) sched_yield();
    return (void *)(uintptr_t)(syscall(SYS_getppid) == -1 && errno == EACCES);
}

static int install(uint32_t result, int sync)
{
    struct instruction ins[] = {MATCH(SYS_getppid, result), STMT(6, ALLOW)};
    struct program p = PROGRAM(ins);
    return syscall(SYS_seccomp, 1, sync, &p);
}

static void *divergent(void *unused)
{
    (void)unused;
    int tid = (int)syscall(SYS_gettid);
    if (install(ERRNO|ERANGE, 0)) tid = -1;
    atomic_store(&stage, tid);
    while (atomic_load(&stage) != 0) sched_yield();
    return (void *)(uintptr_t)(syscall(SYS_getppid) == -1 && errno == ERANGE);
}

int main(int argc, char **argv)
{
    if (argc == 2 && !strcmp(argv[1], "again")) {
        CHECK(prctl(PR_GET_SECCOMP, 0, 0, 0, 0) == 2);
        FAILS(syscall(SYS_getppid), EBUSY);
        return 71;
    }
    CHECK(prctl(PR_GET_SECCOMP, 0, 0, 0, 0) == 0);
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(setuid(1234) == 0);
        FAILS(install(ERRNO|EINVAL, 0), EACCES);
        return 15;
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && WEXITSTATUS(status)==15);
    CHECK(prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0);
    FAILS(prctl(PR_SET_NO_NEW_PRIVS, 0, 0, 0, 0), EINVAL);
    struct instruction bad[] = {STMT(0x20, 64), STMT(6, ALLOW)};
    struct program program = PROGRAM(bad);
    FAILS(syscall(SYS_seccomp, 1, 0, &program), EINVAL);
    bad[0].op = 0xffff;
    FAILS(syscall(SYS_seccomp, 1, 0, &program), EINVAL);
    bad[0].op = 5;
    FAILS(syscall(SYS_seccomp, 1, 0, &program), EINVAL);
    FAILS(install(ALLOW, 0x8000), EINVAL);
    FAILS(syscall(SYS_seccomp, 1, 0, NULL), EFAULT);
    CHECK(prctl(PR_GET_SECCOMP, 0, 0, 0, 0) == 0);
    uint32_t action = TRAP;
    CHECK(syscall(SYS_seccomp, 2, 0, &action) == 0);
    action = 0x77000000;
    FAILS(syscall(SYS_seccomp, 2, 0, &action), EOPNOTSUPP);
    struct instruction words[] = {
        STMT(0x20, 4), {0x15, 1, 0, ARCH}, STMT(6, KILL_GROUP),
        STMT(0x20, 0), {0x15, 0, 3, SYS_getppid},
        STMT(0x20, 20), {0x15, 0, 1, 0x12345678}, STMT(6, ERRNO|EPERM),
        STMT(6, ALLOW),
    };
    struct program filter = PROGRAM(words);
    CHECK(prctl(PR_SET_SECCOMP, 2, &filter, 0, 0)==0);
    CHECK(syscall(SYS_getppid, 0L)>0);
    FAILS(syscall(SYS_getppid, 0x1234567800000000UL), EPERM);
    pthread_t thread;
    void *answer;
    CHECK(!pthread_create(&thread, NULL, worker, NULL));
    while (!atomic_load(&stage)) sched_yield();
    CHECK(install(ERRNO|EACCES, 1)==0);
    atomic_store(&stage, 2);
    CHECK(!pthread_join(thread, &answer) && (uintptr_t)answer==1);
    FAILS(syscall(SYS_getppid), EACCES);
    // An incompatible sibling makes TSYNC fail atomically with its TID.
    atomic_store(&stage, 0);
    CHECK(!pthread_create(&thread, NULL, divergent, NULL));
    while (!atomic_load(&stage)) sched_yield();
    int conflicting = atomic_load(&stage);
    CHECK(conflicting > 0 && install(ERRNO|EBUSY, 1) == conflicting);
    FAILS(syscall(SYS_getppid), EACCES);
    atomic_store(&stage, 0);
    CHECK(!pthread_join(thread, &answer) && (uintptr_t)answer==1);
    CHECK(install(ERRNO|EBUSY, 0)==0);
    FAILS(syscall(SYS_getppid), EBUSY);
    pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        FAILS(syscall(SYS_getppid), EBUSY);
        execl("/filter", "filter", "again", (char *)NULL);
        return 2;
    }
    CHECK(waitpid(pid, &status, 0)==pid && WIFEXITED(status) && WEXITSTATUS(status)==71);
    pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(install(KILL_GROUP, 0)==0);
        syscall(SYS_getppid);
        return 2;
    }
    CHECK(waitpid(pid, &status, 0)==pid && WIFSIGNALED(status) && WTERMSIG(status)==SIGSYS);
    struct sigaction sa = {.sa_flags=SA_SIGINFO, .sa_sigaction=handler};
    CHECK(sigemptyset(&sa.sa_mask)==0 && sigaction(SIGSYS,&sa,NULL)==0);
    CHECK(install(TRAP|42, 0)==0);
    syscall(SYS_getppid);
    CHECK(delivered);
    puts("seccomp filter tsync exec sigsys passed");
    return 0;
}
