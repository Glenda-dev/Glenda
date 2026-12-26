// S10 is a bounded receive attempt. WAITALL carries the accepted prefix in
// the original thread's stack across W2 instead of reissuing that prefix.
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/epoll.h>
#include <unistd.h>
#include "syscall.h"

hidden int __g_wait_ports(void);

// Use a level-triggered registration where the process has a transferable
// readiness port. A close cannot consume data, even if the watch fired.
static int wait_input(int fd)
{
    if (!__g_wait_ports()) {
        struct pollfd f = { .fd = fd, .events = POLLIN };
        return poll(&f, 1, -1);
    }
    int ep = epoll_create1(EPOLL_CLOEXEC);
    if (ep < 0) return -1;
    struct epoll_event event = { .events = EPOLLIN, .data.fd = fd };
    int r = epoll_ctl(ep, EPOLL_CTL_ADD, fd, &event);
    if (!r) r = epoll_wait(ep, &event, 1, -1);
    int saved = errno;
    close(ep);
    errno = saved;
    return r;
}

ssize_t recvfrom(int fd, void *restrict buf, size_t len, int flags,
                 struct sockaddr *restrict addr, socklen_t *restrict alen)
{
    if (!(flags & MSG_WAITALL) || addr)
        return socketcall_cp(recvfrom, fd, buf, len, flags, addr, alen);
    flags &= ~MSG_WAITALL;
    int kind;
    socklen_t n = sizeof kind;
    if (getsockopt(fd, SOL_SOCKET, SO_TYPE, &kind, &n)) return -1;
    if (kind != SOCK_STREAM || flags & (MSG_PEEK | MSG_DONTWAIT) || !len)
        return socketcall_cp(recvfrom, fd, buf, len, flags, addr, alen);
    int mode = fcntl(fd, F_GETFL);
    if (mode < 0) return -1;
    size_t done = 0;
    while (done < len) {
        long r = __socketcall_cp(recvfrom, fd, (char *)buf + done,
                                 len - done, flags, 0, 0);
        if (r > 0) {
            done += r;
            if (mode & O_NONBLOCK) break;
        } else if (r == -EAGAIN && !(mode & O_NONBLOCK)) {
            if (wait_input(fd) < 0) return done ? (ssize_t)done : -1;
        } else {
            return done ? (ssize_t)done : __syscall_ret(r);
        }
    }
    return done;
}
