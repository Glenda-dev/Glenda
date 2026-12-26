#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        if (!(x)) {                                                                                \
            dprintf(2, "PASSCRED_FAIL line=%d errno=%d\n", __LINE__, errno);                       \
            _exit(1);                                                                              \
        }                                                                                          \
    } while (0)
static void enable(int fd) {
    int on = 1;
    socklen_t len = sizeof(on);
    CHECK(!setsockopt(fd, SOL_SOCKET, SO_PASSCRED, &on, len));
    on = 0;
    CHECK(!getsockopt(fd, SOL_SOCKET, SO_PASSCRED, &on, &len) && len == 4 && on == 1);
}
static void receive(int fd, int pid, int flags, int capacity, int wantfd) {
    char data[4];
    struct iovec iov = {data, sizeof data};
    union {
        struct cmsghdr hdr;
        char bytes[64];
    } buf = {0};
    struct msghdr msg = {
        .msg_iov = &iov, .msg_iovlen = 1, .msg_control = &buf, .msg_controllen = capacity};
    CHECK(recvmsg(fd, &msg, flags) == 1 && data[0] == 'x');
    if (capacity < 28) {
        CHECK(msg.msg_flags & MSG_CTRUNC);
        return;
    }
    struct cmsghdr *h = CMSG_FIRSTHDR(&msg);
    CHECK(h && h->cmsg_level == SOL_SOCKET && h->cmsg_type == SCM_CREDENTIALS &&
          h->cmsg_len == CMSG_LEN(sizeof(struct ucred)));
    struct ucred c;
    memcpy(&c, CMSG_DATA(h), sizeof(c));
    CHECK(c.pid == pid && c.uid == getuid() && c.gid == getgid());
    if (wantfd) {
        CHECK(msg.msg_controllen >= CMSG_SPACE(sizeof(struct ucred)) + CMSG_LEN(sizeof(int)));
        h = (struct cmsghdr *)(buf.bytes + CMSG_SPACE(sizeof(struct ucred)));
        int copy = -1;
        CHECK(h && h->cmsg_level == SOL_SOCKET && h->cmsg_type == SCM_RIGHTS &&
              h->cmsg_len == CMSG_LEN(sizeof(int)));
        memcpy(&copy, CMSG_DATA(h), sizeof copy);
        CHECK(copy >= 0 && !close(copy));
    }
}
static void test(int kind) {
    int f[2];
    CHECK(!socketpair(AF_UNIX, kind, 0, f));
    enable(f[1]);
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        CHECK(write(f[0], "x", 1) == 1);
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && !status);
    CHECK(send(f[0], "x", 1, 0) == 1);
    receive(f[1], child, MSG_PEEK, 32, 0);
    receive(f[1], child, 0, 32, 0);
    receive(f[1], getpid(), 0, 32, 0);
    CHECK(send(f[0], "x", 1, 0) == 1);
    receive(f[1], 0, 0, 16, 0);
    struct iovec iov = {"x", 1};
    union {
        struct cmsghdr hdr;
        char bytes[32];
    } buf = {0};
    struct msghdr msg = {
        .msg_iov = &iov, .msg_iovlen = 1, .msg_control = &buf, .msg_controllen = 32};
    struct cmsghdr *h = CMSG_FIRSTHDR(&msg);
    h->cmsg_level = SOL_SOCKET;
    h->cmsg_type = SCM_CREDENTIALS;
    h->cmsg_len = CMSG_LEN(sizeof(struct ucred));
    struct ucred c = {getpid(), getuid(), getgid()};
    memcpy(CMSG_DATA(h), &c, sizeof c);
    CHECK(sendmsg(f[0], &msg, 0) == 1);
    receive(f[1], getpid(), 0, 32, 0);
    if (kind == SOCK_STREAM) {
        int pipefd[2];
        CHECK(!pipe(pipefd));
        h->cmsg_type = SCM_RIGHTS;
        h->cmsg_len = CMSG_LEN(sizeof(int));
        msg.msg_controllen = CMSG_SPACE(sizeof(int));
        memcpy(CMSG_DATA(h), pipefd, sizeof(int));
        CHECK(sendmsg(f[0], &msg, 0) == 1);
        receive(f[1], getpid(), 0, 56, 1);
        CHECK(!close(pipefd[0]) && !close(pipefd[1]));
    }
    CHECK(!close(f[0]) && !close(f[1]));
}
int main(void) {
    alarm(15);
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    CHECK(fd >= 0);
    enable(fd);
    struct sockaddr_un sun = {.sun_family = AF_UNIX, .sun_path = "\0glenda-passcred-absent"};
    CHECK(connect(fd, (void *)&sun, strlen(sun.sun_path + 1) + 3) == -1 && errno == ECONNREFUSED);
    socklen_t len = sizeof(sun);
    CHECK(!getsockname(fd, (void *)&sun, &len) && len == 8 && sun.sun_path[0] == 0);
    close(fd);
    puts("PASSCRED_AGETTY");
    test(SOCK_STREAM);
    puts("PASSCRED_STREAM");
    test(SOCK_DGRAM);
    puts("PASSCRED_DGRAM");
    test(SOCK_SEQPACKET);
    puts("PASSCRED_SEQPACKET");
    puts("PASSCRED_PASS");
}
