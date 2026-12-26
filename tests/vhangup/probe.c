#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <termios.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { dprintf(2, "VHANGUP_FAIL line=%d errno=%d\n", __LINE__, errno); _exit(1); } } while (0)

static void reap(pid_t child) {
    int status;
    CHECK(waitpid(child, &status, 0) == child);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

static void run(void) {
    alarm(20);
    CHECK(setsid() == getpid());
    sigset_t mask, got;
    sigemptyset(&mask);
    sigaddset(&mask, SIGHUP);
    sigaddset(&mask, SIGCONT);
    CHECK(!sigprocmask(SIG_BLOCK, &mask, NULL));
    CHECK(open("/dev/tty", O_RDWR) == -1 && errno == ENXIO);
    CHECK(syscall(SYS_vhangup) == 0);
    CHECK(!sigpending(&got) && !sigismember(&got, SIGHUP) && !sigismember(&got, SIGCONT));
    int master = open("/dev/ptmx", O_RDWR | O_NONBLOCK | O_NOCTTY);
    int id, unlock = 0;
    CHECK(master >= 0 && !ioctl(master, TIOCGPTN, &id) && !ioctl(master, TIOCSPTLCK, &unlock));
    char name[48], byte;
    snprintf(name, sizeof name, "/dev/pts/%d", id);
    int slave = open(name, O_RDWR | O_NOCTTY | O_NONBLOCK);
    CHECK(slave >= 0 && !ioctl(slave, TIOCSCTTY, 0));
    int alias = dup(slave), tty = open("/dev/tty", O_RDWR | O_NONBLOCK);
    CHECK(alias >= 0 && tty >= 0 && tcgetsid(tty) == getpid());
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        CHECK(!setuid(1000));
        CHECK(syscall(SYS_vhangup) == -1 && errno == EPERM);
        // The persona's internal control selector cannot be supplied by ioctl.
        CHECK(ioctl(slave, 0x5437, 0) == -1);
        _exit(0);
    }
    reap(child);
    CHECK(tcgetsid(slave) == getpid());
    CHECK(write(master, "a\n", 2) == 2);
    CHECK(!syscall(SYS_vhangup));
    CHECK(!sigpending(&got) && sigismember(&got, SIGHUP) && sigismember(&got, SIGCONT));
    CHECK(open("/dev/tty", O_RDWR) == -1 && errno == ENXIO);
    CHECK(!close(slave));
    CHECK(read(alias, &byte, 1) == 0);
    CHECK(write(tty, "X", 1) == -1 && errno == EIO);
    CHECK(tcgetsid(alias) == -1 && errno == EIO);
    struct pollfd fd = { .fd = alias, .events = POLLIN | POLLOUT };
    CHECK(poll(&fd, 1, 0) == 1 && (fd.revents & (POLLERR | POLLHUP)) == (POLLERR | POLLHUP));
    int fresh = open(name, O_RDWR | O_NONBLOCK);
    CHECK(fresh >= 0 && tcgetsid(fresh) == getpid());
    CHECK(read(fresh, &byte, 1) == -1 && errno == EAGAIN);
    CHECK(write(alias, "X", 1) == -1 && errno == EIO);
    CHECK(!close(tty) && !close(alias));
    CHECK(write(master, "b\n", 2) == 2);
    CHECK(read(fresh, &byte, 1) == 1 && byte == 'b');
    CHECK(!close(fresh) && !close(master));
}

int main(void) {
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        run();
        _exit(0);
    }
    reap(child);
    puts("VHANGUP_PASS");
    return 0;
}
