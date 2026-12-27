#define _GNU_SOURCE
#include "probe.h"
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <sys/xattr.h>
#include <termios.h>
#include <unistd.h>

#define ROOT "/var/tmp/glenda-proof"
#define LIVE ROOT "/live"
#define PEER ROOT "/peer"
#define STAGE ROOT "/stage"
#define RECORD ROOT "/identity"
#define ATTRIBUTE "user.glenda"
#define GAP ((off_t)(1024 * 1024 + 123))

void report(const char *line) {
  size_t length = strlen(line);
  while (length) {
    ssize_t n = write(STDOUT_FILENO, line, length);
    if (n < 0 && errno == EINTR)
      continue;
    if (n <= 0)
      _exit(126);
    length -= (size_t)n;
    line += n;
  }
}

_Noreturn void fail(const char *step, int code) {
  char line[160];
  snprintf(line, sizeof line, "GLENDA:PROBE FAIL %s errno=%d\n", step, code);
  report(line);
  _exit(1);
}

void close_fd(int fd) { EXPECT("close", close(fd) == 0); }

static int create(const char *path) {
  int fd;
  EXPECT(path, (fd = open(path, O_RDWR | O_CREAT | O_EXCL, 0600)) >= 0);
  return fd;
}

static int existing(const char *path, int flags) {
  int fd;
  EXPECT(path, (fd = open(path, flags)) >= 0);
  return fd;
}

static void flush(int fd) { EXPECT("fsync", fsync(fd) == 0); }

static volatile sig_atomic_t caught;
static volatile unsigned char cow[4096] __attribute__((aligned(4096)));

static void on_signal(int signo) { caught = signo; }

static void process_test(const char *token) {
  char path[96], message[64];
  snprintf(path, sizeof path, "/tmp/glenda-%s", token);
  const size_t len = strlen(token);
  int file = create(path);
  EXPECT("initial-write", write(file, "AB", 2) == 2);
  int append = existing(path, O_APPEND | O_WRONLY);
  EXPECT("append", write(append, "C", 1) == 1);
  close_fd(append);
  EXPECT("seek", lseek(file, 1, SEEK_SET) == 1);
  int ends[2];
  EXPECT("pipe", pipe(ends) == 0);
  struct sigaction action = {.sa_handler = on_signal};
  sigemptyset(&action.sa_mask);
  EXPECT("sigaction", sigaction(SIGUSR1, &action, NULL) == 0);
  sigset_t mask;
  sigemptyset(&mask);
  sigaddset(&mask, SIGUSR1);
  EXPECT("unblock", sigprocmask(SIG_UNBLOCK, &mask, NULL) == 0);
  cow[0] = 42;
  cow[4095] = 77;
  pid_t parent = getpid();
  pid_t child;
  EXPECT("fork", (child = fork()) >= 0);
  if (child == 0) {
    close_fd(ends[0]);
    EXPECT("child-parent", getppid() == parent && getpid() != parent);
    EXPECT("child-inherit", cow[0] == 42 && cow[4095] == 77);
    cow[0] = 13;
    cow[4095] = 17;
    EXPECT("child-offset", read(file, message, 1) == 1 && message[0] == 'B');
    EXPECT("kill-usr1", kill(getpid(), SIGUSR1) == 0);
    EXPECT("handler-return",
           caught == SIGUSR1 && cow[0] == 13 && cow[4095] == 17);
    EXPECT("restored-mask", sigprocmask(SIG_SETMASK, NULL, &mask) == 0 &&
                                sigismember(&mask, SIGUSR1) == 0);
    EXPECT("pipe-write", write(ends[1], token, len + 1) == (ssize_t)(len + 1));
    close_fd(ends[1]);
    close_fd(file);
    _exit(37);
  }
  close_fd(ends[1]);
  int status;
  EXPECT("wait", waitpid(child, &status, 0) == child);
  EXPECT("child-status", WIFEXITED(status) && WEXITSTATUS(status) == 37);
  EXPECT("reaped", waitpid(child, &status, WNOHANG) == -1 && errno == ECHILD);
  EXPECT("parent-cow", cow[0] == 42 && cow[4095] == 77 && caught == 0);
  EXPECT("shared-offset", read(file, message, 1) == 1 && message[0] == 'C');
  EXPECT("file-eof", read(file, message, 1) == 0);
  EXPECT("pipe-first", read(ends[0], message, 1) == 1);
  EXPECT("pipe-short",
         read(ends[0], message + 1, sizeof message - 1) == (ssize_t)len);
  EXPECT("pipe-payload", !memcmp(message, token, len + 1));
  EXPECT("pipe-eof", read(ends[0], message, 1) == 0);
  close_fd(ends[0]);
  close_fd(file);
  EXPECT("cleanup", unlink(path) == 0);
  EXPECT("background-fork", (child = fork()) >= 0);
  if (child == 0) {
    for (;;)
      pause();
  }
  EXPECT("background-live", waitpid(child, &status, WNOHANG) == 0);
  EXPECT("terminate", kill(child, SIGTERM) == 0);
  EXPECT("wait-signal", waitpid(child, &status, 0) == child);
  EXPECT("signal-status", WIFSIGNALED(status) && WTERMSIG(status) == SIGTERM);

  /* The writer remains open, so the read must be interrupted, not EOF.
     Exercise a real, non-restarting signal frame and restore the mask. */
  EXPECT("alarm-action", sigaction(SIGALRM, &action, NULL) == 0);
  sigaddset(&mask, SIGALRM);
  EXPECT("alarm-unblock", sigprocmask(SIG_UNBLOCK, &mask, NULL) == 0);
  EXPECT("empty-pipe", pipe(ends) == 0);
  struct itimerval timer = {.it_value = {.tv_usec = 100000}};
  EXPECT("arm-interrupt", setitimer(ITIMER_REAL, &timer, NULL) == 0);
  EXPECT("interrupt-read",
         read(ends[0], message, sizeof message) == -1 && errno == EINTR &&
             caught == SIGALRM);
  EXPECT("nonblock-writer", fcntl(ends[1], F_SETFL, O_NONBLOCK) == 0);
  static char payload[128 * 1024];
  memset(payload, 0x5a, sizeof payload);
  ssize_t written = write(ends[1], payload, sizeof payload);
  EXPECT("pipe-short-write", written > 0 && written < (ssize_t)sizeof payload);
  close_fd(ends[1]);
  memset(payload, 0, sizeof payload);
  EXPECT("read-short-write", read(ends[0], payload, sizeof payload) == written);
  for (ssize_t j = 0; j < written; j++)
    EXPECT("short-payload", payload[j] == 0x5a);
  EXPECT("short-eof", read(ends[0], message, 1) == 0);
  close_fd(ends[0]);
  snprintf(message, sizeof message, "GLENDA:PROBE EINTR short-write=%zd\n",
           written);
  report(message);
}

struct identity {
  uint64_t ino, replaced;
  char token[49];
  char reserved[7];
};

static void store(const char *token) {
  EXPECT("mkdir", mkdir(ROOT, 0700) == 0);
  int old = create(LIVE);
  EXPECT("old-write", write(old, "old", 3) == 3);
  struct stat prior, pending;
  EXPECT("old-stat", fstat(old, &prior) == 0);
  flush(old);
  close_fd(old);
  int fd = create(STAGE);
  EXPECT("sparse-seek", lseek(fd, GAP, SEEK_SET) == GAP);
  size_t len = strlen(token);
  EXPECT("sentinel-write", write(fd, token, len) == (ssize_t)len);
  EXPECT("staged-stat",
         fstat(fd, &pending) == 0 && pending.st_ino != prior.st_ino);
  EXPECT("link", link(STAGE, PEER) == 0);
  EXPECT("setxattr", setxattr(PEER, ATTRIBUTE, token, len, XATTR_CREATE) == 0);
  flush(fd);
  close_fd(fd);
  EXPECT("replace", rename(STAGE, LIVE) == 0);
  struct identity id = {.ino = pending.st_ino, .replaced = prior.st_ino};
  memcpy(id.token, token, len);
  fd = create(RECORD);
  EXPECT("identity-write", write(fd, &id, sizeof id) == sizeof id);
  flush(fd);
  close_fd(fd);
  fd = existing(ROOT, O_RDONLY | O_DIRECTORY);
  flush(fd);
  close_fd(fd);
  fd = existing("/var/tmp", O_RDONLY | O_DIRECTORY);
  flush(fd);
  close_fd(fd);
  sync();
}

static void check(const char *token) {
  struct identity id;
  struct stat live, peer;
  char buf[8192];
  size_t len = strlen(token);
  int fd = existing(RECORD, O_RDONLY);
  EXPECT("identity-read", read(fd, &id, sizeof id) == sizeof id);
  EXPECT("identity-eof", read(fd, buf, 1) == 0);
  close_fd(fd);
  EXPECT("identity-token", !memcmp(id.token, token, len + 1));
  EXPECT("stage-absent", stat(STAGE, &peer) == -1 && errno == ENOENT);
  EXPECT("live-stat", stat(LIVE, &live) == 0);
  EXPECT("peer-stat", stat(PEER, &peer) == 0);
  EXPECT("identity", id.ino != id.replaced && live.st_ino == id.ino &&
                         peer.st_ino == id.ino && peer.st_dev == live.st_dev);
  EXPECT("hardlinks", live.st_nlink == 2 && peer.st_nlink == 2);
  EXPECT("sparse-size", live.st_size == GAP + (off_t)len &&
                            live.st_blocks > 0 && live.st_blocks * 512 < GAP);
  EXPECT("getxattr",
         getxattr(LIVE, ATTRIBUTE, buf, sizeof buf) == (ssize_t)len &&
             !memcmp(buf, token, len));
  fd = existing(PEER, O_RDONLY);
  off_t left = GAP;
  while (left > 0) {
    size_t n = left < (off_t)sizeof buf ? (size_t)left : sizeof buf;
    EXPECT("hole-read", read(fd, buf, n) == (ssize_t)n);
    for (size_t j = 0; j < n; j++)
      if (buf[j])
        fail("hole-content", 0);
    left -= (off_t)n;
  }
  EXPECT("sentinel-read",
         read(fd, buf, sizeof buf) == (ssize_t)len && !memcmp(buf, token, len));
  EXPECT("sentinel-eof", read(fd, buf, 1) == 0);
  close_fd(fd);
  snprintf(buf, sizeof buf,
           "GLENDA:PROBE inode=%llu old=%llu links=%lu size=%lld blocks=%lld\n",
           (unsigned long long)id.ino, (unsigned long long)id.replaced,
           (unsigned long)live.st_nlink, (long long)live.st_size,
           (long long)live.st_blocks);
  report(buf);
}

#ifdef __riscv
static void capabilities(void) {
  struct pair { int64_t key; uint64_t value; };
  struct pair query[] = {{3, 0}, {4, 0}, {8, 0}, {1000, 99}};
  EXPECT("rv-probe", syscall(SYS_riscv_hwprobe, query, 4, 0, 0, 0) == 0);
  EXPECT("rv-isa", (query[0].value & 1) && (query[1].value & 3) == 3 &&
                       query[2].value && query[3].key == -1 && !query[3].value);
  uint64_t allowed[4] = {0};
  long size = syscall(SYS_sched_getaffinity, 0, sizeof allowed, allowed);
  EXPECT("rv-affinity", size >= 8 && size <= (long)sizeof allowed &&
                            allowed[0] && !allowed[1] && !allowed[2] && !allowed[3]);
  uint64_t cpus = 0;
  EXPECT("rv-filter", syscall(SYS_riscv_hwprobe, query, 3, sizeof cpus, &cpus,
                              1) == 0 && cpus == allowed[0]);
  uint64_t subset = allowed[0] & (allowed[0] - 1);
  if (subset) {
    cpus = subset;
    EXPECT("rv-subset", syscall(SYS_riscv_hwprobe, query, 3, sizeof cpus,
                                &cpus, 1) == 0 && cpus == subset);
  }
  query[1].value |= 4;
  EXPECT("rv-no-vector", syscall(SYS_riscv_hwprobe, query, 2, sizeof cpus,
                                 &cpus, 1) == 0 && !cpus);
  EXPECT("rv-error", syscall(SYS_riscv_hwprobe, query, 1, 0, 0, 2) == -1 &&
                         errno == EINVAL);
  EXPECT("rv-icache", syscall(SYS_riscv_flush_icache, 0, 0, 0) == 0);
  report("GLENDA:PROBE hwprobe=rv64gc filter=1 icache=1\n");
}
#endif

static void info(void) {
#ifdef __riscv
  capabilities();
#endif
  struct termios attr;
  pid_t pid = getpid(), sid, pgid;
  EXPECT("sid", (sid = getsid(0)) > 0);
  EXPECT("pgid", (pgid = getpgrp()) > 0);
  EXPECT("tcgetattr", tcgetattr(0, &attr) == 0);
  EXPECT("tty-fds", isatty(0) && isatty(1) && isatty(2));
  pid_t foreground = tcgetpgrp(0);
  EXPECT("foreground", foreground == pgid);
  char buf[256], self[64], expected[32];
  ssize_t n;
  EXPECT("proc-self", (n = readlink("/proc/self", self, sizeof self - 1)) > 0);
  self[n] = 0;
  snprintf(expected, sizeof expected, "%d", pid);
  EXPECT("proc-self-pid", !strcmp(self, expected));
  snprintf(buf, sizeof buf,
           "GLENDA:PROBE pid=%d ppid=%d sid=%d pgid=%d lflag=%x self=%s\n", pid,
           getppid(), sid, pgid, (unsigned)attr.c_lflag, self);
  report(buf);
  snprintf(buf, sizeof buf, "GLENDA:PROBE fg=%d uid=%u euid=%u gid=%u\n",
           foreground, getuid(), geteuid(), getgid());
  report(buf);
}

int main(int argc, char **argv) {
  const char *token = argc == 3 ? argv[2] : "";
  if (argc == 2 && !strcmp(argv[1], "info"))
    info();
  else if (argc == 2 && !strcmp(argv[1], "net"))
    test_network();
  else if (argc == 2 && !strcmp(argv[1], "dns"))
    test_dns();
  else {
    const char *allowed =
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";
    if (!*token || strlen(token) > 48 ||
        strspn(token, allowed) != strlen(token))
      fail("token", EINVAL);
    if (!strcmp(argv[1], "unix"))
      process_test(token);
    else if (!strcmp(argv[1], "store")) {
      store(token);
      check(token);
    } else if (!strcmp(argv[1], "check"))
      check(token);
    else
      fail("command", EINVAL);
  }
  char line[128];
  snprintf(line, sizeof line, "GLENDA:PROBE PASS %s%s%s\n", argv[1],
           *token ? " " : "", token);
  report(line);
  return 0;
}
