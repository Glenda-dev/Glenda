// Keep the original open description reachable through a different number.
// EPOLL_CTL_MOD on the reused number must not select the old registration.
#include <sys/select.h>
static int old_alias, current_fd, reuse_ep;
#define FIRST_COOKIE 0x123456789abcdef0ULL
#define SECOND_COOKIE 0xfedcba9876543210ULL

#ifdef GLENDA_TEST_MIXED
static int control_fd;
static void mixed_sets(void) {
  struct pollfd rows[] = {
      {control_fd, POLLOUT, 0}, {old_alias, POLLIN, 0}, {1, POLLOUT, 0}};
  CHECK(poll(rows, 3, 0) == 3 && rows[0].revents == POLLOUT &&
        rows[1].revents == POLLIN && rows[2].revents == POLLOUT);
  CHECK(poll(rows, 3, -1) == 3 && rows[0].revents == POLLOUT &&
        rows[1].revents == POLLIN && rows[2].revents == POLLOUT);
  fd_set read, write;
  FD_ZERO(&read);
  FD_ZERO(&write);
  FD_SET(old_alias, &read);
  FD_SET(control_fd, &write);
  FD_SET(1, &write);
  CHECK(pselect(old_alias + 1, &read, &write, 0, 0, 0) == 3 &&
        FD_ISSET(old_alias, &read) && FD_ISSET(control_fd, &write) &&
        FD_ISSET(1, &write));
  rows[0].events = POLLIN;
  rows[1].fd = current_fd;
  CHECK(poll(rows, 2, 2) == 0 && !rows[0].revents && !rows[1].revents);
}
#endif

static void reuse_begin(void) {
  reuse_ep = epoll_create1(EPOLL_CLOEXEC);
  int original = eventfd(0, EFD_NONBLOCK);
  old_alias = dup(original);
  CHECK(reuse_ep >= 0 && original >= 0 && old_alias >= 0);
  struct epoll_event ctl = {.events = EPOLLET | EPOLLIN | EPOLLONESHOT,
                            .data.u64 = FIRST_COOKIE};
  CHECK(!epoll_ctl(reuse_ep, EPOLL_CTL_ADD, original, &ctl));
  CHECK(!close(original));
  current_fd = eventfd(0, EFD_NONBLOCK);
  CHECK(current_fd == original);
  ctl.data.u64 = SECOND_COOKIE;
  CHECK(epoll_ctl(reuse_ep, EPOLL_CTL_MOD, current_fd, &ctl) == -1 &&
        errno == ENOENT);
  CHECK(!epoll_ctl(reuse_ep, EPOLL_CTL_ADD, current_fd, &ctl));
  CHECK(!eventfd_write(old_alias, 3));
  struct pollfd f[] = {
      {current_fd, POLLIN, 0}, {old_alias, POLLIN, 0}, {old_alias, POLLIN, 0}};
  CHECK(poll(f, 3, 0) == 2 && !f[0].revents && f[1].revents == POLLIN &&
        f[2].revents == POLLIN);
#ifdef GLENDA_TEST_SELECT
  fd_set r, w, x;
  FD_ZERO(&r);
  FD_SET(old_alias, &r);
  FD_SET(current_fd, &r);
  w = x = r;
  struct timeval tv = {0};
  int n = (current_fd > old_alias ? current_fd : old_alias) + 1;
  CHECK(select(n, &r, &w, &x, &tv) == 3);
  CHECK(FD_ISSET(old_alias, &r) && !FD_ISSET(current_fd, &r));
  CHECK(FD_ISSET(old_alias, &w) && FD_ISSET(current_fd, &w));
  CHECK(!FD_ISSET(old_alias, &x) && !FD_ISSET(current_fd, &x));
  NOTE("W3 select read=1 write=2 except=0");
#ifdef GLENDA_TEST_LEVELS
  CHECK(poll(f, 3, -1) == 2 && !f[0].revents && f[1].revents == POLLIN &&
        f[2].revents == POLLIN);
  CHECK(poll(f, 1, 2) == 0 && !f[0].revents);
  struct timespec ts = {1, 0};
  CHECK(pselect(n, &r, &w, &x, &ts, 0) == 3 && FD_ISSET(old_alias, &r) &&
        FD_ISSET(current_fd, &w));
  FD_ZERO(&r);
  FD_SET(current_fd, &r);
  ts.tv_sec = 0;
  ts.tv_nsec = 2000000;
  CHECK(pselect(n, &r, 0, 0, &ts, 0) == 0 && !FD_ISSET(current_fd, &r));
  NOTE("Ready poll select duplicates timeout");
#endif
#endif
#ifdef GLENDA_TEST_MIXED
  mixed_sets();
  NOTE("Ready mixed before");
#endif
  NOTE("C9 reused number alias ready twice");
}

static void reuse_finish(void) {
#ifdef GLENDA_TEST_MIXED
  mixed_sets();
  NOTE("Ready mixed after");
#endif
  struct epoll_event e[2];
  CHECK(epoll_wait(reuse_ep, e, 2, 0) == 1 && e[0].data.u64 == FIRST_COOKIE);
  CHECK(!eventfd_write(current_fd, 7));
  CHECK(epoll_wait(reuse_ep, e, 2, 0) == 1 && e[0].data.u64 == SECOND_COOKIE);
  CHECK(!eventfd_write(old_alias, 4));
  CHECK(epoll_wait(reuse_ep, e, 2, 0) == 0);
  CHECK(!close(old_alias));
  struct epoll_event ctl = {.events = EPOLLET | EPOLLIN | EPOLLONESHOT,
                            .data.u64 = SECOND_COOKIE + 1};
  CHECK(!epoll_ctl(reuse_ep, EPOLL_CTL_MOD, current_fd, &ctl));
  CHECK(epoll_wait(reuse_ep, e, 2, 0) == 1 &&
        e[0].data.u64 == SECOND_COOKIE + 1);
  eventfd_t v;
  CHECK(!eventfd_read(current_fd, &v) && v == 7);
  CHECK(!close(current_fd) && !close(reuse_ep));
#ifdef GLENDA_TEST_SELECT
  struct timespec ts = {0};
  fd_set r;
  FD_ZERO(&r);
  FD_SET(current_fd, &r);
  CHECK(pselect(current_fd + 1, &r, 0, 0, &ts, 0) == -1 && errno == EBADF);
  CHECK(FD_ISSET(current_fd, &r));
  NOTE("W3 pselect preserved EBADF");
#ifdef GLENDA_TEST_LEVELS
  struct pollfd closed = {current_fd, POLLIN, 0};
  CHECK(poll(&closed, 1, -1) == 1 && closed.revents == POLLNVAL);
  CHECK(pselect(current_fd + 1, &r, 0, 0, 0, 0) == -1 && errno == EBADF &&
        FD_ISSET(current_fd, &r));
  NOTE("Ready poll select stale fd");
#endif
#endif
  NOTE("C9 old new rearmed cookies");
}
