// Dynamic musl probe of the x86-64 syscall and signal-frame conventions.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/utsname.h>
#include <ucontext.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)

static __thread int sentinel = 42;
static volatile sig_atomic_t delivered;
static unsigned char alternate[65536];

static void handler(int sig, siginfo_t *si, void *context)
{
    ucontext_t *uc = context;
    uintptr_t here = (uintptr_t)&uc;
    if (sig == SIGUSR1 && si->si_signo == sig && si->si_pid == getpid()
        && uc->uc_mcontext.gregs[REG_RIP] != 0 && uc->uc_mcontext.gregs[REG_RSP] != 0
        && uc->uc_mcontext.fpregs != NULL && sentinel == 42
        && here >= (uintptr_t)alternate && here < (uintptr_t)alternate + sizeof(alternate))
        delivered = 1;
    __asm__ volatile ("pxor %%xmm15, %%xmm15" ::: "xmm15");
}

int main(int argc, char **argv)
{
    CHECK(argc > 0);
    struct utsname u;
    struct stat st, st2;
    CHECK(uname(&u) == 0 && !strcmp(u.machine, "x86_64"));
    CHECK(getauxval(AT_PAGESZ) == 4096 && getauxval(AT_RANDOM));
    uintptr_t fs;
    CHECK(syscall(SYS_arch_prctl, 0x1003, &fs) == 0);
    CHECK(fs == (uintptr_t)__builtin_thread_pointer() && sentinel == 42);
    int fd = syscall(SYS_open, argv[0], O_RDONLY, 0);
    CHECK(fd >= 0);
    CHECK(syscall(SYS_fstat, fd, &st) == 0 && st.st_size > 0 && S_ISREG(st.st_mode));
    CHECK(syscall(SYS_stat, argv[0], &st2) == 0 && st2.st_ino == st.st_ino);
    CHECK(syscall(SYS_dup2, fd, fd) == fd && close(fd) == 0);
    struct sigaction sa = {.sa_flags = SA_SIGINFO | SA_ONSTACK, .sa_sigaction = handler};
    stack_t stack = {.ss_sp = alternate, .ss_size = sizeof(alternate)};
    CHECK(sigaltstack(&stack, NULL) == 0);
    CHECK(sigemptyset(&sa.sa_mask) == 0 && sigaction(SIGUSR1, &sa, NULL) == 0);
    long ax = SYS_kill;
    uint64_t marker = 0x1122334455667788, returned;
    __asm__ volatile ("movq %2, %%xmm15\n\tsyscall\n\tmovq %%xmm15, %1"
                      : "+a"(ax), "=r"(returned)
                      : "r"(marker), "D"((long)getpid()), "S"((long)SIGUSR1)
                      : "rcx", "r11", "xmm15", "memory", "cc");
    CHECK(ax == 0 && delivered && returned == marker && sentinel == 42);
    puts("AMD64 TLS stat signal XMM passed");
    return 0;
}
