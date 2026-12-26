// Keep the original open description reachable through a different number.
// EPOLL_CTL_MOD on the reused number must not select the old registration.
#include <sys/select.h>
static int old_alias, current_fd, reuse_ep;
#define FIRST_COOKIE 0x123456789abcdef0ULL
#define SECOND_COOKIE 0xfedcba9876543210ULL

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
#endif
  NOTE("C9 reused number alias ready twice");
}

static void reuse_finish(void) {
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
  CHECK(pselect(current_fd+1, &r, 0, 0, &ts, 0)==-1 && errno==EBADF);
  CHECK(FD_ISSET(current_fd, &r));
  NOTE("W3 pselect preserved EBADF");
#endif
  NOTE("C9 old new rearmed cookies");
}
