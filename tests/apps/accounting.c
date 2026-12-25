// Linux LP64 child status and CPU accounting probe for Glenda.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/times.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)

static long usec(struct timeval v)
{
    return v.tv_sec * 1000000L + v.tv_usec;
}

static void busy(void)
{
    volatile uint64_t n = 3;
    for (int i = 0; i < 1000000; i++)
        n = n*3 + 1;
}

int main(void)
{
    struct rusage before, child, after, self;
    struct tms a, b;
    siginfo_t info = {0};
    int status;
    CHECK(syscall(SYS_pidfd_open, 0, 0) == -1 && errno == EINVAL);
    int fd = syscall(SYS_pidfd_open, getpid(), 0);
    CHECK(fd >= 0 && fcntl(fd, F_GETFD) == FD_CLOEXEC);
    CHECK(syscall(SYS_pidfd_send_signal, fd, 0, NULL, 0) == 0);
    CHECK(syscall(SYS_waitid, 3, fd, &info, WEXITED, NULL) == -1 && errno == ECHILD);
    CHECK(close(fd) == 0);
    CHECK(getrusage(RUSAGE_CHILDREN, &before) == 0);
    clock_t now = times(&a);
    CHECK(now != (clock_t)-1);
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        busy();
        _exit(37);
    }
    fd = syscall(SYS_pidfd_open, pid, 0);
    CHECK(fd >= 0);
    struct pollfd pollfd = {.fd = fd, .events = POLLIN};
    CHECK(poll(&pollfd, 1, 2000) == 1 && (pollfd.revents & POLLIN));
    CHECK(syscall(SYS_waitid, 3, fd, &info, WEXITED | WNOWAIT, &child) == 0);
    CHECK(info.si_signo == SIGCHLD && info.si_code == CLD_EXITED);
    CHECK(info.si_pid == pid && info.si_status == 37 && info.si_uid == getuid());
    CHECK(usec(child.ru_utime) > 0);
    CHECK(getrusage(RUSAGE_CHILDREN, &after) == 0);
    CHECK(usec(after.ru_utime) == usec(before.ru_utime));
    CHECK(wait4(pid, &status, 0, &child) == pid && WIFEXITED(status) && WEXITSTATUS(status) == 37);
    CHECK(getrusage(RUSAGE_CHILDREN, &after) == 0);
    CHECK(usec(after.ru_utime) >= usec(before.ru_utime) + usec(child.ru_utime));
    CHECK(poll(&pollfd, 1, 0) == 1 && (pollfd.revents & POLLHUP));
    CHECK(close(fd) == 0);
    fd = -1;
    pid = syscall(SYS_clone, 0x1000 | SIGCHLD, 0, &fd, 0, 0);
    CHECK(pid >= 0);
    if (!pid) {
        usleep(20000);
        _exit(17);
    }
    CHECK(fd >= 0);
    CHECK(syscall(SYS_waitid, 3, fd, &info, WEXITED, &child) == 0);
    CHECK(info.si_pid == pid && info.si_status == 17);
    CHECK(waitpid(pid, &status, 0) == -1 && errno == ECHILD);
    CHECK(close(fd) == 0);
    busy();
    for (int i = 0; i < 1000; i++)
        CHECK(syscall(SYS_getpid) > 0);
    CHECK(getrusage(RUSAGE_SELF, &self) == 0);
    CHECK(usec(self.ru_utime) > 0 && usec(self.ru_stime) >= 0);
    CHECK(times(&b) >= now && b.tms_utime >= a.tms_utime && b.tms_stime >= a.tms_stime);
    CHECK(getrusage(RUSAGE_THREAD, &self) == 0 && usec(self.ru_utime) > 0);
    puts("pidfd waitid accounting passed");
    return 0;
}
