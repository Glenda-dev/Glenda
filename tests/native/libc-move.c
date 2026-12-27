// Distributed libc probe. Only ordinary user interfaces can advance the test.
#define _GNU_SOURCE
#include <errno.h>
#include <time.h>
#include <fcntl.h>
#include <fenv.h>
#include <netinet/in.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <unistd.h>

#define NOTE(msg)                                                              \
  write(1, "GLENDA:LIBC " msg "\n", sizeof("GLENDA:LIBC " msg "\n") - 1)
#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x)) {                                                                \
      dprintf(1, "GLENDA:LIBC failure line=%d errno=%d\n", __LINE__, errno);   \
      _Exit(81);                                                               \
    }                                                                          \
  } while (0)
#ifdef GLENDA_TEST_SHARED
#include "shared-words.h"
#endif
#ifdef GLENDA_TEST_MASKS
#include "masks.h"
#endif
static pthread_mutex_t owner, gate;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static _Atomic int held, migrated, attempted, unlocked, waiting, returned;
static _Atomic int second_wait, cleaned;
static volatile sig_atomic_t deliveries;
#ifdef GLENDA_TEST_SIGNALS
extern int glenda_signal_checkpoint(void);
static volatile sig_atomic_t receipts, during_move;
#endif
static void sig_handler(int sig) {
#ifdef GLENDA_TEST_SIGNALS
  if (sig == SIGURG) {
    during_move++;
    return;
  }
  if (sig == SIGUSR2) {
    if (++receipts == 1) {
      NOTE("C8 active checkpoint");
      if (glenda_signal_checkpoint())
        receipts = -1;
      NOTE("C8 active deferred");
    }
    return;
  }
#endif
  if (sig == SIGUSR1 && ++deliveries == 1 && kill(getpid(), SIGUSR1))
    deliveries = -1;
}
static void cleanup(void *arg) {
  CHECK(!pthread_mutex_unlock(arg));
  cleaned++;
  NOTE("C4 cancellation relocked");
}
static int wakeup, counters[2], aliases[2], edge;
static _Thread_local int tls;
static pthread_key_t key;
static _Atomic int destructors;
static void on_exit_key(void *p) {
  CHECK(p == &tls && tls == 42 && cleaned == 1);
  CHECK(!pthread_getspecific(key));
  if (++destructors == 1)
    CHECK(!pthread_setspecific(key, p));
}
static void file_limit(void) {
  struct rlimit rl;
  CHECK(!getrlimit(RLIMIT_NOFILE, &rl));
  CHECK(rl.rlim_cur == 192 && rl.rlim_max == 192);
}

static void add(int ep, int fd, unsigned mask) {
  struct epoll_event e = {.events = mask, .data.fd = fd};
  CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, fd, &e) == 0);
}
static int take(int ep, int timeout, int fd) {
  struct epoll_event e;
  int rc = epoll_wait(ep, &e, 1, timeout);
  CHECK(rc == 0 || (rc == 1 && e.data.fd == fd));
  return rc;
}
static volatile int *stack_alias;
static int *tls_alias;
static _Atomic unsigned progress;
#ifdef GLENDA_TEST_MAPS
#include "map-move.h"
#endif

static __attribute__((noinline)) void descend(unsigned depth, int ep) {
  volatile int page[192];
  page[0] = (int)depth + 11;
  page[191] = (int)depth + 17;
  if (depth) {
    descend(depth - 1, ep);
  } else {
    int rounding = fegetround();
    CHECK(rounding == FE_TONEAREST && !fesetround(FE_DOWNWARD));
    stack_alias = &page[97];
    tls_alias = &tls;
    page[97] = 61;
    held = 1;
    CHECK(take(ep, 0, -1) == 0);
    CHECK(fegetround() == FE_DOWNWARD && !fesetround(rounding));
    CHECK(stack_alias == &page[97] && tls_alias == &tls);
    migrated = 1;
#ifdef GLENDA_TEST_SHARED
    shared_move();
#endif
#ifdef GLENDA_TEST_MAPS
    extend_target();
#endif
    for (int i = 0; i < 1024; ++i)
      progress++;
    while (!attempted)
      sched_yield();
    CHECK(progress == 2048 && page[97] == 62 && tls == 42);
  }
  CHECK(page[0] == (int)depth + 11 && page[191] == (int)depth + 17);
}

static void *holder(void *unused) {
  int ep = epoll_create1(0);
  CHECK(ep >= 0);
  pthread_t me = pthread_self();
  tls = 41;
  CHECK(!pthread_setspecific(key, &tls));
  errno = EDOM;
  CHECK(pthread_mutex_lock(&owner) == 0);
  NOTE("C3 lock");
  descend(24, ep);
  CHECK(me == pthread_self() && tls == 42 && errno == EDOM);
  CHECK(!destructors && !cleaned && pthread_getspecific(key) == &tls);
  file_limit();
  NOTE("stack25 tls fenv atomic2048");
  CHECK(pthread_mutex_lock(&owner) == EDEADLK);
  NOTE("C3 reentry EDEADLK");
  CHECK(pthread_mutex_unlock(&owner) == 0);
  NOTE("C3 unlocked");
  unlocked = 1;
  CHECK(!pthread_mutex_lock(&gate));
  pthread_cleanup_push(cleanup, &gate);
  second_wait = 1;
  for (;;)
    CHECK(!pthread_cond_wait(&cv, &gate));
  pthread_cleanup_pop(1);
  return 0;
}
static void *waiter(void *unused) {
  CHECK(!pthread_mutex_lock(&gate));
  int *addr = &tls;
  tls = 53;
  waiting = 1;
  while (!wakeup)
    CHECK(!pthread_cond_wait(&cv, &gate));
  CHECK(tls == 53 && addr == &tls && !pthread_mutex_unlock(&gate));
  NOTE("C4 old wait acquired");
  returned = 1;
  for (;;)
    sched_yield();
}
#ifdef GLENDA_TEST_CONDITIONS
#include "conditions.h"
#endif
#ifdef GLENDA_TEST_TAKE
static unsigned arm;
static int bell;
extern int glenda_take_race(int, unsigned *, int);
#endif
static _Atomic int entering, spawned;
static void *new_thread(void *addr) {
  CHECK(!pthread_getspecific(key) && !tls && *(volatile unsigned *)addr == 73);
  file_limit();
  tls = 91;
  entering = 1;
  CHECK(!pthread_mutex_lock(&owner));
  CHECK(!pthread_mutex_unlock(&owner));
  spawned = 1;
#ifdef GLENDA_TEST_TAKE
  while (!__atomic_load_n(&arm, __ATOMIC_ACQUIRE))
    sched_yield();
  struct timespec start, now;
  CHECK(!clock_gettime(CLOCK_MONOTONIC, &start));
  do {
    sched_yield();
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &now));
  } while ((now.tv_sec-start.tv_sec)*1000000000L + now.tv_nsec-start.tv_nsec < 20000000);
  CHECK(!eventfd_write(bell, 1));
#endif
#ifdef GLENDA_TEST_CONDITIONS
  timed_waiter();
#endif
  return addr;
}
static void transmit(int fd, unsigned n, char value) {
  char buf[4096];
  for (int i = 0; i < sizeof buf; i++)
    buf[i] = value;
  while (n) {
    ssize_t r = write(fd, buf, n < sizeof buf ? n : sizeof buf);
    if (r < 0 && errno == EAGAIN) {
      sched_yield();
      continue;
    }
    CHECK(r > 0);
    n -= r;
  }
}
static int connect_peer(int listener, int ep) {
  int fd;
  while ((fd = accept4(listener, 0, 0, SOCK_NONBLOCK)) < 0)
    CHECK(errno == EAGAIN && take(ep, -1, listener) == 1);
  return fd;
}
#ifdef GLENDA_TEST_PIPE
#include "pipe-move.h"
#ifdef GLENDA_TEST_REUSE
#include "reuse-fd.h"
#endif
#endif
int main(void) {
  file_limit();
  NOTE("P17 master 192");
  int pair[2];
  CHECK(!socketpair(AF_UNIX, SOCK_STREAM, 0, pair));
  sigset_t block, orig;
  struct sigaction sa = {.sa_handler = sig_handler};
  sigemptyset(&block);
  sigaddset(&block, SIGUSR1);
#ifdef GLENDA_TEST_SIGNALS
  sigaddset(&block, SIGUSR2);
  sigaddset(&block, SIGURG);
  CHECK(!sigaction(SIGURG, &sa, 0));
  CHECK(!sigaction(SIGUSR2, &sa, 0) && !kill(getpid(), SIGUSR2) && receipts == 1);
#endif
  CHECK(!sigaction(SIGUSR1, &sa, 0) &&
        !pthread_sigmask(SIG_BLOCK, &block, &orig));
#ifdef GLENDA_TEST_SHARED
  shared_setup();
#endif
  pid_t p = fork();
  CHECK(p >= 0);
  if (p) {
    sigset_t after;
#ifdef GLENDA_TEST_SIGNALS
    CHECK(!kill(getpid(), SIGUSR2) && receipts == 1);
    NOTE("C8 pending before suspend");
    sigset_t first = orig;
    sigaddset(&first, SIGURG);
    CHECK(sigsuspend(&first) == -1 && errno == EINTR && receipts == 2 &&
          !deliveries && !during_move);
    CHECK(!pthread_sigmask(SIG_SETMASK, 0, &after) &&
          sigismember(&after, SIGUSR2) && sigismember(&after, SIGUSR1));
    NOTE("C8 pending delivered");
    CHECK(sigsuspend(&orig) == -1 && errno == EINTR && during_move == 1 &&
          receipts == 2 && !deliveries);
    CHECK(!pthread_sigmask(SIG_SETMASK, 0, &after) && sigismember(&after, SIGURG));
    NOTE("C8 split delivered");
#endif
    CHECK(sigsuspend(&orig) == -1 && errno == EINTR && deliveries == 1);
    CHECK(sigsuspend(&orig) == -1 && errno == EINTR && deliveries == 2);
    CHECK(!pthread_sigmask(SIG_SETMASK, &orig, &after) &&
          sigismember(&after, SIGUSR1));
    file_limit();
#ifdef GLENDA_TEST_SHARED
    shared_master();
#endif
    NOTE("C8 master resumed");
    for (;;)
      sched_yield();
  }
  file_limit();
  NOTE("P17 worker 192");
#ifdef GLENDA_TEST_MASKS
  struct sigaction action = {.sa_handler = mask_handler};
  CHECK(!sigaction(SIGUSR2, &action, NULL));
#endif
#ifdef GLENDA_TEST_MIXED
  control_fd=pair[0];
#endif
  CHECK(!pthread_key_create(&key, on_exit_key));
  int listener = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
  struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(8080)};
  CHECK(listener >= 0 && !bind(listener, (void *)&a, sizeof a) &&
        !listen(listener, 4));
  int l = epoll_create1(0);
  add(l, listener, EPOLLIN);
  int spin = epoll_create1(0);
  edge = epoll_create1(0);
  for (int i = 0; i < 2; i++) {
    counters[i] = eventfd(0, EFD_NONBLOCK | (i ? EFD_SEMAPHORE : 0));
    aliases[i] = dup(counters[i]);
    CHECK(counters[i] >= 0 && aliases[i] >= 0);
    add(edge, counters[i], EPOLLIN | EPOLLET);
    CHECK(!eventfd_write(counters[i], 1));
  }
  pthread_mutexattr_t attr;
  CHECK(!pthread_mutexattr_init(&attr) &&
        !pthread_mutexattr_settype(&attr, PTHREAD_MUTEX_ERRORCHECK));
  CHECK(!pthread_mutex_init(&owner, &attr) &&
        !pthread_mutex_init(&gate, &attr));
  pthread_t a1, a2;
  CHECK(!pthread_create(&a1, 0, holder, 0));
  while (!held)
    sched_yield();
  volatile int *saved_stack = stack_alias;
  int *saved_tls = tls_alias;
  CHECK(!take(spin, 0, -1));
  NOTE("early wait");
  CHECK(!pthread_create(&a2, 0, waiter, 0));
  while (!waiting || !held)
    sched_yield();
  while (!migrated)
    CHECK(!take(spin, 0, -1));
#ifdef GLENDA_TEST_SHARED
  shared_wait();
#endif
  CHECK(fegetround() == FE_TONEAREST && *saved_tls == 41 && *saved_stack == 61);
#ifdef GLENDA_TEST_MAPS
  extend_source();
#endif
  *saved_stack = 62;
  *saved_tls = 42;
  for (int i = 0; i < 1024; ++i)
    progress++;
  CHECK(pthread_mutex_unlock(&owner) == EPERM);
  NOTE("C3 alien EPERM");
  attempted = 1;
  while (!unlocked || !second_wait)
    sched_yield();
  CHECK(!pthread_mutex_lock(&owner) && !pthread_mutex_unlock(&owner));
  NOTE("C3 complete");
#ifdef GLENDA_TEST_MASKS
  exercise_masks(pair[0], 0);
#endif
#ifdef GLENDA_TEST_TAKE
  int remote_ep = epoll_create1(EPOLL_CLOEXEC);
  int remote_bell = eventfd(0, EFD_NONBLOCK);
  CHECK(remote_ep >= 0 && remote_bell >= 0);
  add(remote_ep, remote_bell, EPOLLIN);
  CHECK(!take(remote_ep, 1, remote_bell));
  int remote_step = glenda_take_race(remote_ep, NULL, remote_bell);
  if (remote_step) {
    dprintf(1, "GLENDA:LIBC remote take failure step=%d\n", remote_step);
    _Exit(84);
  }
  eventfd_t remote_count;
  CHECK(!eventfd_read(remote_bell, &remote_count) && remote_count == 1);
  CHECK(!close(remote_ep) && !close(remote_bell));
  NOTE("Port remote timeout and same batch");
#endif
#ifdef GLENDA_TEST_SIGNALS
  CHECK(!kill(getppid(), SIGURG));
  NOTE("C8 split sent");
#endif
  struct epoll_event signals[2];
  CHECK(epoll_wait(edge, signals, 2, 0) == 2 &&
        signals[0].data.fd != signals[1].data.fd);
  CHECK(epoll_wait(edge, signals, 2, 0) == 0);
  for (int i = 0; i < 2; i++)
    CHECK(!eventfd_write(aliases[i], 1));
  NOTE("C9 second edge armed");
#ifdef GLENDA_TEST_PIPE
  pipe_begin();
#ifdef GLENDA_TEST_REUSE
  reuse_begin();
#endif
#endif
  int file = open("/usr/local/nginx/html/blocks.bin", O_RDONLY),
      alias = dup(file);
  char bytes[37];
  CHECK(file >= 0 && alias >= 0 && read(file, bytes, 13) == 13 &&
        read(alias, bytes + 13, 11) == 11);
  int one = connect_peer(listener, l);
  transmit(one, 65536, 'a');
  int out = epoll_create1(0);
  add(out, one, EPOLLOUT);
  int two = connect_peer(listener, l);
  transmit(two, 65537, 'b');
  CHECK(!close(two));
#ifdef GLENDA_TEST_MESSAGES
  int pairfd[2];
  CHECK(!socketpair(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0, pairfd));
  CHECK(pairfd[0] >= 128 && pairfd[1] >= 128 && fcntl(pairfd[1], F_GETFD) == FD_CLOEXEC);
  int peerfd = dup(pairfd[1]);
  CHECK(peerfd >= 128 && !close(pairfd[1]));
  char packet[8] = "*******";
  CHECK(!send(pairfd[0], "", 0, 0));
  CHECK(send(pairfd[0], "123456", 6, 0) == 6);
  CHECK(!recv(peerfd, packet, 1, MSG_PEEK) && packet[0] == '*');
  struct pollfd packetfd = {peerfd, POLLIN, 0};
  CHECK(poll(&packetfd, 1, 0) == 1 && packetfd.revents == POLLIN);
  NOTE("S10 datagram zero peek queued");
  char input[12] = {0};
#else
  char input[9] = {0};
#endif
  ssize_t snapshot;
  do {
    snapshot = recv(one, input, sizeof input, MSG_PEEK);
    if (snapshot < 0) {
      CHECK(errno == EAGAIN);
      sched_yield();
    }
  } while (snapshot < 0);
  CHECK(snapshot == 3 && !memcmp(input, "abc", 3));
#ifdef GLENDA_TEST_PREFIX
  CHECK(!memcmp(input + 3, (char[6]){0}, 6));
  NOTE("S10 peek delivered abc after waitall");
#else
  memset(input, 0, sizeof input);
  CHECK(!fcntl(one, F_SETFL, 0));
  NOTE("S10 peek=3");
#ifdef GLENDA_TEST_PENDING
  extern void glenda_arm_pending(int);
  glenda_arm_pending(control_fd);
  NOTE("C9 mixed armed");
#endif
#ifdef GLENDA_TEST_CLAIM
  extern void glenda_arm_claim(int, int);
  extern int glenda_claim_stage(void);
  glenda_arm_claim(aliases[0], aliases[1]);
  NOTE("C9 armed claim");
#endif
  // Only the original prefix is present. The remote host supplies the
  // suffix once the source VM and its fabric endpoint have both stopped.
#ifdef GLENDA_TEST_MESSAGES
  CHECK(recv(one, input, sizeof input, MSG_WAITALL) == 9);
  CHECK(!input[9] && !input[10] && !input[11]);
  CHECK(!recv(one, input, sizeof input, 0));
  NOTE("S10 eof short=9 wanted=12");
  CHECK(!recv(peerfd, packet, 1, 0) && packet[0] == '*');
  CHECK(recv(peerfd, packet, 3, MSG_PEEK | MSG_TRUNC) == 6 && !memcmp(packet,"123*",4));
  memset(packet, '*', sizeof packet);
  CHECK(recv(peerfd, packet, 3, MSG_TRUNC) == 6 && !memcmp(packet,"123*",4));
  CHECK(!poll(&packetfd, 1, 0) && !packetfd.revents);
  CHECK(recv(peerfd, packet, 1, 0) == -1 && errno == EAGAIN);
  CHECK(!close(peerfd) && !close(pairfd[0]));
  NOTE("S10 datagram consumed zero trunc=6 copied=3");
#else
  CHECK(recv(one, input, sizeof input, MSG_WAITALL) == sizeof input);
#endif
  CHECK(!memcmp(input, "abcdefghi", sizeof "abcdefghi" - 1));
  NOTE("S10 waitall=3+6");
#ifdef GLENDA_TEST_MASKS
  exercise_masks(pair[0], 1);
#endif
#endif
#ifdef GLENDA_TEST_CLAIM
  CHECK(glenda_claim_stage() == 4);
  NOTE("C9 batch=2 oneshot rearmed=1");
#endif
  CHECK(!fcntl(one, F_SETFL, O_NONBLOCK));
  CHECK(take(out, -1, one) == 1);
  CHECK(read(file, bytes + 24, 13) == 13);
  for (int i = 0; i < 37; i++)
    CHECK(bytes[i] == i);
  NOTE("offset 13+11+13");
#ifdef GLENDA_TEST_MAPS
  CHECK(map_phase == 4 && regions[0][0] == 301 && regions[2][0] == 303 && regions[1][1023] == 601);
  NOTE("maps after withdrawal");
#endif
#ifdef GLENDA_TEST_PIPE
  pipe_finish();
#endif
#ifdef GLENDA_TEST_PORT
  extern int glenda_port_cuts(int);
  int empty = epoll_create1(EPOLL_CLOEXEC);
  CHECK(empty >= 0);
  int error = glenda_port_cuts(empty);
  if (error) {
    dprintf(1, "GLENDA:LIBC port failure step=%d\n", error);
    _Exit(82);
  }
  CHECK(!close(empty));
  NOTE("Port full cancel replay late-ack twice");
#ifdef GLENDA_TEST_REUSE
  reuse_finish();
#endif
#endif
  volatile unsigned *page =
      mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK(page != MAP_FAILED && *page == 0);
  file_limit();
  CHECK(!destructors && !cleaned && !pthread_getspecific(key));
  *page = 73;
  pthread_t t;
  void *ret;
  CHECK(!pthread_mutex_lock(&owner));
#ifdef GLENDA_TEST_TAKE
  int probe = epoll_create1(EPOLL_CLOEXEC);
  bell = eventfd(0, EFD_NONBLOCK);
  struct epoll_event ready = {.events = EPOLLIN, .data.fd = bell};
  CHECK(probe >= 0 && bell >= 0 && !epoll_ctl(probe, EPOLL_CTL_ADD, bell, &ready));
#endif
  CHECK(!pthread_create(&t, 0, new_thread, (void *)page));
  while (!entering)
    sched_yield();
  for (int i = 0; i < 10; i++)
    sched_yield();
  CHECK(!pthread_mutex_unlock(&owner));
#ifdef GLENDA_TEST_CONDITIONS
  while (!spawned)
    sched_yield();
  NOTE("new page and thread");
  transfer_condition(a1, t, (void *)page);
#else
#ifdef GLENDA_TEST_TAKE
  int step = glenda_take_race(probe, &arm, -1);
  if (step) {
    dprintf(1, "GLENDA:LIBC take failure step=%d\n",step);
    _Exit(83);
  }
  eventfd_t count;
  CHECK(!eventfd_read(bell, &count) && count == 1);
  CHECK(!close(probe) && !close(bell));
  NOTE("Port timeout pending wake replay once");
#endif
  CHECK(!pthread_join(t, &ret) && ret == page && spawned);
  NOTE("new page and thread");

  CHECK(!pthread_mutex_lock(&gate));
  CHECK(!pthread_cancel(a1));
  wakeup = 1;
  CHECK(!pthread_cond_signal(&cv) && !pthread_mutex_unlock(&gate));
  while (!returned || !cleaned)
    sched_yield();
#endif
  void *status = 0;
  CHECK(!pthread_join(a1, &status) && status == PTHREAD_CANCELED &&
        cleaned == 1 && destructors == 2);
  CHECK(!pthread_key_delete(key));
#ifdef GLENDA_TEST_CONDITIONS
  NOTE("C4 requeued 1 timeout 1 cancel 1 broadcast 2");
#endif
  NOTE("C2 clean=1 destructors=2");
  CHECK(!kill(getppid(), SIGUSR1));
  CHECK(epoll_wait(edge, signals, 2, 0) == 2);
  CHECK(signals[0].data.fd != signals[1].data.fd);
  for (int i = 0; i < 2; i++) {
    eventfd_t v;
    CHECK(!eventfd_read(aliases[i], &v) && v == (i ? 1 : 2));
#ifdef GLENDA_TEST_REUSE
    if (i) {
      CHECK(epoll_wait(edge, signals, 2, 0) == 0);
      NOTE("C9 semaphore no new edge");
    }
#endif
    if (i)
      CHECK(!eventfd_read(counters[i], &v) && v == 1);
    CHECK(eventfd_read(aliases[i], &v) == -1 && errno == EAGAIN);
  }
  NOTE("C9 alias normal=2 semaphore=1+1");
  int pool[64], used = 0;
  while (used < 64) {
    int fd = eventfd(0, EFD_NONBLOCK);
    if (fd < 0)
      break;
    pool[used++] = fd;
  }
  CHECK(used > 0 && used < 64 && errno == EMFILE);
  int last = pool[--used];
  CHECK(!close(last) && eventfd(0, EFD_NONBLOCK) == last);
  CHECK(!close(last));
  while (used)
    CHECK(!close(pool[--used]));
  NOTE("C11 descriptor quota restored");
  transmit(one, 1, 'c');
  NOTE("complete");
  for (;;)
    sched_yield();
}
