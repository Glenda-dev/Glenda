#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        if (!(x)) {                                                                                \
            dprintf(2, "clone3 fail %d errno=%d\n", __LINE__, errno);                              \
            _exit(1);                                                                              \
        }                                                                                          \
    } while (0)
extern long spawn(uint64_t *, long, volatile int *, long);
static volatile int shared;
static void handler(int sig) { (void)sig; }
int main(void) {
    uint64_t args[12] = {0};
    args[4] = SIGCHLD;
    CHECK(syscall(SYS_clone3, args, 63) == -1 && errno == EINVAL);
    CHECK(syscall(SYS_clone3, args, 4097) == -1 && errno == E2BIG);
    args[11] = 1;
    CHECK(syscall(SYS_clone3, args, sizeof args) == -1 && errno == E2BIG);
    args[11] = 0;
    args[0] = 0x20000000;
    CHECK(syscall(SYS_clone3, args, 88) == -1 && errno == ENOSYS);
    args[0] = 0;
    int status;
    pid_t child = syscall(SYS_clone3, args, 64);
    CHECK(child >= 0);
    if (!child) {
        shared = 10;
        _exit(23);
    }
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 23 &&
          !shared);
    puts("CLONE3_FORK");
    int pidfd = -1;
    args[0] = 0x1000;
    args[1] = (uintptr_t)&pidfd;
    child = syscall(SYS_clone3, args, sizeof args);
    CHECK(child >= 0);
    if (!child)
        _exit(0);
    CHECK(pidfd >= 0 && waitpid(child, &status, 0) == child && !status && !close(pidfd));
    puts("CLONE3_PIDFD");
    CHECK(signal(SIGUSR1, handler) != SIG_ERR && signal(SIGUSR2, SIG_IGN) != SIG_ERR);
    args[0] = 0x100004100ULL;
    args[1] = 0;
    for (int fault = 0; fault < 2; fault++) {
        shared = 0;
        child = spawn(args, 88, &shared, fault);
        CHECK(child > 0 && shared == 42 && waitpid(child, &status, 0) == child);
        if (fault)
            CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGSEGV);
        else
            CHECK(status == 0);
    }
    puts("CLONE3_VFORK");
    args[0] = 0x100000000ULL;
    child = syscall(SYS_clone3, args, 88);
    CHECK(child >= 0);
    if (!child) {
        CHECK(signal(SIGUSR1, SIG_DFL) == SIG_DFL);
        CHECK(signal(SIGUSR2, SIG_DFL) == SIG_IGN);
        _exit(0);
    }
    CHECK(waitpid(child, &status, 0) == child && !status && signal(SIGUSR1, SIG_DFL) == handler);
    puts("CLONE3_PASS");
    return 0;
}
