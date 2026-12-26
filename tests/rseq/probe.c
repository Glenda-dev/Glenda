#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/auxv.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <ucontext.h>
#include <unistd.h>

struct area {
    uint32_t cpu_start, cpu;
    uint64_t cs;
    uint32_t flags, node, cid, pad;
} __attribute__((aligned(32)));
static struct area self, other;
extern int critical(struct area *, int);
extern char abort_ip[];
static volatile sig_atomic_t delivered;
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        if (!(x)) {                                                                                \
            dprintf(2, "rseq fail line=%d errno=%d\n", __LINE__, errno);                           \
            _exit(1);                                                                              \
        }                                                                                          \
    } while (0)
#include "abi.h"
#define reg(a, n, f, s) syscall(SYS_rseq, (a), (n), (f), (s))
static void handler(int n, siginfo_t *si, void *context) {
    (void)si;
    if (n != SIGSEGV || self.cs ||
        (uintptr_t)SAVED_PC(((ucontext_t *)context)->uc_mcontext) != (uintptr_t)abort_ip)
        _exit(2);
    delivered++;
}
static void *thread(void *arg) {
    CHECK(!reg(arg, 32, 0, SIG));
    CHECK(reg(arg, 32, 0, SIG) == -1 && errno == EBUSY);
    return arg;
}
int main(int argc, char **argv) {
    CHECK(getauxval(27) == 28 && getauxval(28) == 32);
    CHECK(reg(&self, 32, 1, SIG) == -1 && errno == EINVAL);
    CHECK(reg(&self, 31, 0, SIG) == -1 && errno == EINVAL);
    CHECK(reg((char *)&self + 1, 32, 0, SIG) == -1 && errno == EINVAL);
    CHECK(reg(NULL, 32, 0, SIG) == -1 && errno == EFAULT);
    self.cs = 42;
    self.cpu = self.cpu_start = self.node = self.cid = 99;
    CHECK(!reg(&self, 32, 0, SIG));
    CHECK(!(self.cs | self.cpu_start | self.cpu | self.node | self.cid));
    if (argc == 2)
        return 0;
    CHECK(reg(&self, 32, 0, SIG) == -1 && errno == EBUSY);
    CHECK(reg(&other, 32, 0, SIG) == -1 && errno == EINVAL);
    CHECK(reg(&self, 32, 1, 0) == -1 && errno == EPERM);
    CHECK(critical(&self, 0) == 1 && !self.cs);
    puts("GLENDA_RSEQ_TIMER");
    struct sigaction sa = {.sa_sigaction = handler, .sa_flags = SA_SIGINFO};
    CHECK(!sigaction(SIGSEGV, &sa, NULL));
    for (int i = 0; i < 10 && !delivered; i++)
        CHECK(critical(&self, 1) == 1 && !self.cs);
    CHECK(delivered == 1);
    puts("GLENDA_RSEQ_SIGNAL");
    for (int i = 0; i < 2; i++) {
        pthread_t th;
        void *result = NULL;
        CHECK(!pthread_create(&th, NULL, thread, &other));
        CHECK(!pthread_join(th, &result) && result == &other);
    }
    int status;
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(reg(&self, 32, 0, SIG) == -1 && errno == EBUSY);
        execl(argv[0], argv[0], "exec", NULL);
        _exit(3);
    }
    CHECK(waitpid(pid, &status, 0) == pid && status == 0);
    pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(signal(SIGSEGV, SIG_DFL) != SIG_ERR);
        CHECK(!reg(&self, 32, 1, SIG));
        CHECK(!reg(&self, 32, 0, SIG ^ 1));
        critical(&self, 0);
        _exit(4);
    }
    CHECK(waitpid(pid, &status, 0) == pid && WIFSIGNALED(status) && WTERMSIG(status) == SIGSEGV);
    puts("GLENDA_RSEQ_BAD_SIGNATURE");
    CHECK(!reg(&self, 32, 1, SIG) && self.cpu == UINT32_MAX && !self.cpu_start && !self.node &&
          !self.cid);
    puts("GLENDA_RSEQ_PASS");
    return 0;
}
