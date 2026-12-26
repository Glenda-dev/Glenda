#define _GNU_SOURCE
#ifdef GLENDA_WEB_CUTS
#define main glenda_paired_start
#endif
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <string.h>
#include <sys/socket.h>
#include <pthread.h>
#include <signal.h>
#include <stdlib.h>
#include <unistd.h>

extern unsigned glenda_test_cut(unsigned);
#define CHECK(condition)                                                       \
  do {                                                                         \
    if (!(condition))                                                          \
      _Exit(__LINE__);                                                         \
  } while (0)
#define NOTE(str) write(1, str "\n", sizeof(str))
static volatile sig_atomic_t handled;
static _Atomic unsigned launched;
static int *(*counter)(void);
static _Thread_local unsigned tls = 19;

static void on_signal(int sig) {
  if (sig == SIGUSR1)
    handled++;
}
static void *start(void *p) {
  launched++;
  CHECK(tls == 19 && *counter() == 41);
  *counter() = 61;
  return p;
}
// Inspect kernel effects after a lost reply. Neither S11 operation has
// replay authority. The test does not issue a second send or receive.
static void rights(void) {
  int c[2], p[2];
  CHECK(!socketpair(AF_UNIX, SOCK_STREAM, 0, c) && !pipe(p));
  char byte = 'X';
  struct iovec data = {&byte, 1};
  union { struct cmsghdr align; char buf[CMSG_SPACE(sizeof(int))]; } a = {0};
  struct msghdr msg = {.msg_iov = &data, .msg_iovlen = 1, .msg_control = &a,
                       .msg_controllen = sizeof a};
  struct cmsghdr *ctl = CMSG_FIRSTHDR(&msg);
  ctl->cmsg_level = SOL_SOCKET;
  ctl->cmsg_type = SCM_RIGHTS;
  ctl->cmsg_len = CMSG_LEN(sizeof(int));
  memcpy(CMSG_DATA(ctl), p, sizeof(int));
  struct pollfd rd = {c[0], POLLIN, 0};
  glenda_test_cut(8);
  CHECK(sendmsg(c[1], &msg, 0) == -1 && errno == EINTR);
  CHECK(glenda_test_cut(0) == 512 && !poll(&rd, 1, 0));
  glenda_test_cut(9);
  CHECK(sendmsg(c[1], &msg, 0) == -1 && errno == EIO);
  CHECK(glenda_test_cut(0) == 512 && poll(&rd, 1, 0) == 1);
  CHECK(!close(p[0]) && !close(c[1]));
  memset(&a, 0, sizeof a);
  byte = 0;
  glenda_test_cut(10);
  CHECK(recvmsg(c[0], &msg, MSG_CMSG_CLOEXEC) == -1 && errno == EINTR);
  CHECK(glenda_test_cut(0) == 1024 && !byte && !ctl->cmsg_len);
  glenda_test_cut(11);
  CHECK(recvmsg(c[0], &msg, MSG_CMSG_CLOEXEC) == -1 && errno == EIO);
  CHECK(glenda_test_cut(0) == 1024 && byte == 'X' && !msg.msg_flags);
  CHECK(ctl->cmsg_level == SOL_SOCKET && ctl->cmsg_type == SCM_RIGHTS &&
        ctl->cmsg_len == CMSG_LEN(sizeof(int)));
  int fd;
  memcpy(&fd, CMSG_DATA(ctl), sizeof fd);
  CHECK(fcntl(fd, F_GETFD) == FD_CLOEXEC);
  CHECK(write(p[1], "Q", 1) == 1 && !close(p[1]));
  CHECK(read(fd, &byte, 1) == 1 && byte == 'Q' && !read(fd, &byte, 1));
  CHECK(!read(c[0], &byte, 1) && !close(c[0]) && !close(fd));
  NOTE("SCM_RIGHTS send recv before after one fd");
}
int main(void) {
  const char *lib = "libtlsprobe.so";
  for (unsigned cut = 1; cut <= 2; ++cut) {
    glenda_test_cut(cut);
    CHECK(!dlopen(lib, RTLD_NOW) && dlerror());
    CHECK(glenda_test_cut(0) == (1 | 2 | 8));
    CHECK(!dlopen(lib, RTLD_NOLOAD | RTLD_NOW) && dlerror());
    CHECK(!dlsym(RTLD_DEFAULT, "glenda_counter") && dlerror());
  }
  NOTE("Images before and after stage rolled back");
#ifndef GLENDA_WEB_CUTS
  glenda_test_cut(3);
  void *h = dlopen(lib, RTLD_NOW | RTLD_LOCAL);
  CHECK(h && glenda_test_cut(0) == 7);
  counter = dlsym(h, "glenda_counter");
  CHECK(counter && *counter() == 41);
  *counter() = 73;
  pthread_t t;
  void *result;
  for (unsigned cut = 6; cut <= 7; ++cut) {
    glenda_test_cut(cut);
    CHECK(pthread_create(&t, 0, start, h) == EAGAIN);
    CHECK(glenda_test_cut(0) == (cut == 6 ? 16 : 16 | 256));
    CHECK(!launched && *counter() == 73 && tls == 19);
  }
  NOTE("TLS before prepare and after abandoned");
  glenda_test_cut(3);
  CHECK(!pthread_create(&t, 0, start, h));
  CHECK(glenda_test_cut(0) == (16 | 32));
  CHECK(!pthread_join(t, &result) && result == h && launched == 1);
  CHECK(*counter() == 73);
  NOTE("Images and Threads replay once");
#endif
  struct sigaction old = {0}, sa = {.sa_handler = on_signal};
  sigemptyset(&sa.sa_mask);
  glenda_test_cut(4);
  CHECK(sigaction(SIGUSR1, &sa, 0) == -1 && errno == EINTR);
  CHECK(glenda_test_cut(0) == 128);
  CHECK(!sigaction(SIGUSR1, 0, &old) && old.sa_handler == SIG_DFL);
  glenda_test_cut(5);
  CHECK(sigaction(SIGUSR1, &sa, 0) == -1 && errno == EIO);
  CHECK(glenda_test_cut(0) == 128);
  CHECK(!sigaction(SIGUSR1, 0, &old) && old.sa_handler == on_signal);
  glenda_test_cut(3);
  CHECK(!kill(getpid(), SIGUSR1));
  CHECK(glenda_test_cut(0) == 64 && handled == 1);
#ifndef GLENDA_WEB_CUTS
  CHECK(!dlclose(h));
#else
  CHECK(signal(SIGUSR1, SIG_DFL) == on_signal);
#endif
  NOTE("Signals before and after action verified once");
  rights();
#ifdef GLENDA_WEB_CUTS
  glenda_test_cut(12);
#endif
  return 0;
}
