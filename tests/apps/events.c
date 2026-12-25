// Guest-side musl ABI test. No service mocks or host event providers.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)

int main(void)
{
    int ep = epoll_create1(EPOLL_CLOEXEC);
    int fd = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
    CHECK(ep >= 0 && fd >= 0);
    CHECK(fcntl(ep, F_GETFD) == FD_CLOEXEC);
    CHECK((fcntl(fd, F_GETFL) & O_NONBLOCK) != 0);
    struct epoll_event ev = {.events = EPOLLIN, .data.u64 = UINT64_C(0xfedcba9812345678)};
    struct epoll_event out[2];
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, fd, &ev) == 0);
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, fd, &ev) == -1 && errno == EEXIST);
    CHECK(epoll_wait(ep, out, 2, 0) == 0);
    eventfd_t val;
    CHECK(eventfd_read(fd, &val) == -1 && errno == EAGAIN);
    sigset_t blocked;
    CHECK(sigemptyset(&blocked) == 0 && sigaddset(&blocked, SIGUSR1) == 0);
    struct timespec start, end;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &start) == 0);
    CHECK(epoll_pwait(ep, out, 2, 20, &blocked) == 0);
    CHECK(clock_gettime(CLOCK_MONOTONIC, &end) == 0);
    CHECK((end.tv_sec - start.tv_sec)*1000000000L + end.tv_nsec - start.tv_nsec >= 20000000L);
    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        usleep(30000);
        _exit(eventfd_write(fd, 7) == 0 ? 0 : 1);
    }
    CHECK(epoll_pwait(ep, out, 2, 2000, &blocked) == 1);
    CHECK(out[0].data.u64 == ev.data.u64 && out[0].events == EPOLLIN);
    CHECK(epoll_wait(ep, out, 2, 0) == 1);
    CHECK(eventfd_read(fd, &val) == 0 && val == 7);
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    CHECK(epoll_ctl(ep, EPOLL_CTL_DEL, fd, NULL) == 0);
    CHECK(close(fd) == 0);
    int fds[2];
    CHECK(pipe2(fds, O_CLOEXEC | O_NONBLOCK) == 0);
    ev.events = EPOLLIN | EPOLLOUT | EPOLLET | EPOLLRDHUP;
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, fds[0], &ev) == 0);
    for (int i = 0; i < 2; i++) {
        char c;
        CHECK(write(fds[1], "x", 1) == 1);
        CHECK(epoll_wait(ep, out, 2, 10) == 1 && out[0].events == EPOLLIN);
        CHECK(epoll_wait(ep, out, 2, 0) == 0);
        CHECK(read(fds[0], &c, 1) == 1 && c == 'x');
    }
    CHECK(close(fds[0]) == 0 && close(fds[1]) == 0 && close(ep) == 0);
    puts("eventfd and epoll passed");
    return 0;
}
