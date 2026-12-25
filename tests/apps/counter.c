// Read-only ARM64 EL0 counter checks. Each prohibited MRS runs in a child.
#define _GNU_SOURCE
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/wait.h>
#include <unistd.h>

#define READ(reg, v) __asm__ volatile("isb; mrs %0, " #reg : "=r"(v) :: "memory")

int main(void) {
    uint64_t freq, before, after;
    READ(cntfrq_el0, freq);
    READ(cntvct_el0, before);
    if (!freq || usleep(2000) != 0) return 1;
    READ(cntvct_el0, after);
    if (after <= before) return 2;
    for (int i = 0; i < 3; ++i) {
        pid_t child = fork();
        if (child < 0) return 3;
        if (child == 0) {
            uint64_t unused;
            if (i == 0) READ(cntpct_el0, unused);
            if (i == 1) READ(cntp_ctl_el0, unused);
            if (i == 2) READ(cntv_ctl_el0, unused);
            _exit(10 + i);
        }
        int status;
        if (waitpid(child, &status, 0) != child || !WIFSIGNALED(status) ||
            WTERMSIG(status) != SIGILL) return 20 + i;
    }
    puts("ARM64 EL0 virtual counter only");
    return 0;
}
