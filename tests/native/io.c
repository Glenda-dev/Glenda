// Real descriptors on both sides. The sender must be reaped before the
// receiver gets its queued right and consumes the pipe.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <sys/eventfd.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/select.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { dprintf(2, "IO FAIL line=%d errno=%d\n", __LINE__, errno); _exit(__LINE__); } } while (0)

static volatile sig_atomic_t delivered;
static void selected(int signo) { if (signo == SIGUSR1) delivered++; }

static void select_interrupt(void) {
  int p[2];
  CHECK(!pipe(p));
  struct sigaction sa = {.sa_handler = selected};
  sigset_t block, old, active;
  sigemptyset(&block);
  sigaddset(&block,SIGUSR1);
  CHECK(!sigaction(SIGUSR1,&sa,0));
  CHECK(!sigprocmask(SIG_BLOCK,&block,&old));
  CHECK(!kill(getpid(),SIGUSR1) && !delivered);
  fd_set in;
  FD_ZERO(&in);
  FD_SET(p[0],&in);
  struct timespec to = {1,0};
  CHECK(pselect(p[0]+1,&in,0,0,&to,&old)==-1 && errno==EINTR);
  CHECK(delivered==1 && FD_ISSET(p[0],&in) && to.tv_sec==1);
  CHECK(!sigprocmask(SIG_SETMASK,0,&active) && sigismember(&active,SIGUSR1)==1);
  FD_SET(64,&in);
  struct timeval delay = {0,100000};
  CHECK(select(64,&in,0,0,&delay)==0 && !FD_ISSET(p[0],&in) && FD_ISSET(64,&in));
  CHECK(write(p[1],"x",1)==1);
  FD_SET(p[0],&in);
  CHECK(pselect(64,&in,0,0,0,&old)==1 && FD_ISSET(p[0],&in));
  CHECK(!sigprocmask(SIG_SETMASK,0,&active) && sigismember(&active,SIGUSR1)==1);
  CHECK(!sigprocmask(SIG_SETMASK,&old,0));
  CHECK(!close(p[0]) && !close(p[1]));
  puts("IO select timeout boundary64 EINTR restored");
}

static _Atomic int entering;
static int waiting_fd;
static void *wait_original(void *arg) {
  if (arg) {
    struct pollfd row = {waiting_fd, POLLIN, 0};
    entering = 1;
    CHECK(poll(&row, 1, 2000) == 1 && row.revents == POLLNVAL);
  } else {
    struct timeval tv = {2,0};
    fd_set bits;
    FD_ZERO(&bits);
    FD_SET(waiting_fd,&bits);
    entering = 1;
    CHECK(select(waiting_fd+1,&bits,0,0,&tv) == -1 && errno == EBADF);
    CHECK(FD_ISSET(waiting_fd,&bits));
  }
  return 0;
}

static void replace_waited_fd(void) {
  for (int test=0; test<2; test++) {
    entering = 0;
    waiting_fd=eventfd(0,EFD_NONBLOCK);
    int replacement=eventfd(7,EFD_NONBLOCK);
    CHECK(waiting_fd>=0 && replacement>=0);
    pthread_t waiter;
    CHECK(!pthread_create(&waiter, 0, wait_original, test ? &test : 0));
    while (!entering) sched_yield();
    CHECK(!usleep(50000));
    // An atomic dup2 replacement leaves no gap where the number is closed.
    CHECK(dup2(replacement, waiting_fd)==waiting_fd);
    CHECK(!pthread_join(waiter,0));
    eventfd_t value;
    CHECK(!eventfd_read(waiting_fd,&value) && value==7);
    CHECK(!close(waiting_fd) && !close(replacement));
  }
  puts("IO poll select dup2 stale generation");
}

static int ready(int fd, int ms) {
  struct pollfd f[2] = {{fd, POLLIN, 0}, {-1, POLLIN, -1}};
  int n = poll(f, 2, ms);
  CHECK(n >= 0 && n <= 1 && !f[1].revents);
  return f[0].revents;
}

static int right(int channel, int fd) {
  char marker = fd < 0 ? 0 : 'R';
  struct iovec iov = {&marker, 1};
  union { struct cmsghdr align; char bytes[CMSG_SPACE(sizeof(int))]; } control = {0};
  struct msghdr m = {.msg_iov=&iov, .msg_iovlen=1, .msg_control=&control,
                     .msg_controllen=sizeof control};
  struct cmsghdr *c = CMSG_FIRSTHDR(&m);
  if (fd >= 0) {
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    c->cmsg_len = CMSG_LEN(sizeof fd);
    memcpy(CMSG_DATA(c), &fd, sizeof fd);
    CHECK(sendmsg(channel, &m, 0) == 1);
  } else {
    CHECK(recvmsg(channel, &m, MSG_CMSG_CLOEXEC) == 1 && marker == 'R');
    CHECK(!m.msg_flags && c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS &&
          c->cmsg_len == CMSG_LEN(sizeof fd));
    memcpy(&fd, CMSG_DATA(c), sizeof fd);
    CHECK(fd >= 0 && fcntl(fd, F_GETFD) == FD_CLOEXEC);
  }
  return fd;
}

int main(void) {
  char b[128];
  int s[2], c[2], d[2];
  CHECK(!socketpair(AF_UNIX, SOCK_DGRAM, 0, d));
  CHECK(!send(d[0], "", 0, 0) && send(d[0], "123456", 6, 0) == 6);
  CHECK(ready(d[1], 0) & POLLIN);
  CHECK(!recv(d[1], b, 1, MSG_PEEK) && !recv(d[1], b, 1, 0));
  memset(b, '*', sizeof b);
  CHECK(recv(d[1], b, 3, MSG_TRUNC | MSG_PEEK) == 6 && !memcmp(b, "123*", 4));
  CHECK(recv(d[1], b, 3, MSG_TRUNC) == 6 && !memcmp(b, "123*", 4));
  CHECK(!ready(d[1], 1) && !close(d[0]) && !close(d[1]));
  puts("IO datagram zero peek trunc");
  CHECK(!socketpair(AF_UNIX, SOCK_STREAM, 0, s));
  CHECK(!socketpair(AF_UNIX, SOCK_STREAM, 0, c));
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    CHECK(!close(c[0]));
    int p[2];
    CHECK(!pipe(p));
    for (int i=0; i<100; i++) b[i]=(char)i;
    CHECK(write(p[1], b, 100) == 100);
    right(c[1], p[0]);
    CHECK(!close(p[0]) && !close(p[1]));
    CHECK(send(s[1], "abc", 3, 0) == 3);
    // Seeing an empty peer after this send proves a consumed prefix.
    int left;
    do {
      CHECK(ioctl(s[0], FIONREAD, &left) == 0);
      sched_yield();
    } while (left);
    CHECK(!close(s[0]));
    CHECK(send(s[1], "defgh", 5, 0) == 5);
    _exit(27);
  }
  CHECK(!close(c[1]) && !close(s[1]));
  CHECK(ready(s[0], 5000) & POLLIN);
  CHECK(recv(s[0], b, 8, MSG_PEEK) == 3 && !memcmp(b, "abc", 3));
  CHECK(recv(s[0], b, 6, MSG_WAITALL) == 6 && !memcmp(b, "abcdef", 6));
  CHECK(recv(s[0], b, 8, MSG_WAITALL) == 2 && !memcmp(b, "gh", 2));
  CHECK(!recv(s[0], b, 1, 0) && !close(s[0]));
  int status;
  CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status)==27);
  CHECK(waitpid(child, &status, WNOHANG) < 0 && errno == ECHILD);
  puts("IO stream waitall 3+3 eof=2 sender reaped");
  CHECK(ready(c[0], 0) & POLLIN);
  int fd = right(c[0], -1);
  CHECK(!close(c[0]) && (ready(fd, 0) & POLLIN));
  fd_set r, w, x;
  FD_ZERO(&r);
  FD_SET(fd,&r);
  w=x=r;
  struct timeval tv = {0};
  struct timespec ts = {0};
  CHECK(select(fd+1,&r,&w,&x,&tv)==1 && FD_ISSET(fd,&r) && !FD_ISSET(fd,&w) && !FD_ISSET(fd,&x));
  CHECK(pselect(fd+1,&r,0,0,&ts,0)==1 && FD_ISSET(fd,&r));
  CHECK(read(fd, b, sizeof b) == 100);
  for (int i=0; i<100; i++) CHECK(b[i]==i);
  CHECK(!read(fd, b, 1) && !close(fd));
  CHECK(ready(fd, 0) == POLLNVAL);
  CHECK(select(fd+1,&r,0,0,&tv)==-1 && errno==EBADF && FD_ISSET(fd,&r));
  puts("IO select pselect eof invalid");
  puts("IO pipe rights 100 eof=0 poll invalid");
  select_interrupt();
  replace_waited_fd();
  return 0;
}
