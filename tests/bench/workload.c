#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static void bad(const char *op) {
  fprintf(stderr, "BENCH FAILURE %s errno=%d\n", op, errno);
  _exit(1);
}

#define CHECK(test)                                                            \
  do {                                                                         \
    if (!(test))                                                               \
      bad(#test);                                                              \
  } while (0)

static uint64_t now(void) {
  struct timespec ts;
  CHECK(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
  return (uint64_t)ts.tv_sec * 1000000000ull + ts.tv_nsec;
}

enum { chunk = 64 * 1024 };
static unsigned char data[chunk], result[chunk];
static int source, sink, channel[2], self;
static int tcp[2], udp[2];
static struct sockaddr_in destination;

static struct sockaddr_in bind_local(int fd) {
  struct sockaddr_in addr = {.sin_family = AF_INET,
                             .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
  socklen_t len = sizeof addr;
  CHECK(fd >= 0 && bind(fd, (struct sockaddr *)&addr, len) == 0);
  CHECK(getsockname(fd, (struct sockaddr *)&addr, &len) == 0 &&
        len == sizeof(addr) && addr.sin_port &&
        addr.sin_addr.s_addr == htonl(INADDR_LOOPBACK));
  return addr;
}
static void sockets(void) {
  int server = socket(AF_INET, SOCK_STREAM, 0);
  struct sockaddr_in addr = bind_local(server);
  CHECK(listen(server, 1) == 0);
  tcp[0] = socket(AF_INET, SOCK_STREAM, 0);
  CHECK(tcp[0] >= 0 &&
        connect(tcp[0], (struct sockaddr *)&addr, sizeof addr) == 0);
  tcp[1] = accept(server, NULL, NULL);
  CHECK(tcp[1] >= 0 && close(server) == 0);
  udp[0] = socket(AF_INET, SOCK_DGRAM, 0);
  udp[1] = socket(AF_INET, SOCK_DGRAM, 0);
  CHECK(udp[0] >= 0);
  destination = bind_local(udp[1]);
}
static void tcp_roundtrip(void) {
  enum { bytes = 512 };
  for (int i = 0; i < 2; i++) {
    data[0]++;
    CHECK(send(tcp[i], data, bytes, 0) == bytes);
    size_t done = 0;
    while (done < bytes) {
      ssize_t n = recv(tcp[1 - i], result + done, bytes - done, 0);
      CHECK(n > 0);
      done += (size_t)n;
    }
    CHECK(memcmp(data, result, bytes) == 0);
  }
}
static void udp_transfer(void) {
  enum { bytes = 1024 };
  data[0]++;
  CHECK(sendto(udp[0], data, bytes, 0, (struct sockaddr *)&destination,
               sizeof destination) == bytes);
  CHECK(recv(udp[1], result, bytes, 0) == bytes &&
        memcmp(data, result, bytes) == 0);
}
static void poll_ready(void) {
  struct pollfd fd = {.fd = channel[1], .events = POLLOUT};
  CHECK(poll(&fd, 1, 0) == 1 && fd.revents == POLLOUT);
}

static void get_pid(void) { CHECK(syscall(SYS_getpid) == self); }
static void metadata(void) {
  struct stat st;
  CHECK(stat("/bin/sh", &st) == 0 && S_ISREG(st.st_mode) && st.st_size > chunk);
}
static void fdstat(void) {
  struct stat st;
  CHECK(fstat(source, &st) == 0 && st.st_size > chunk);
}
static void pipe_transfer(void) {
  CHECK(write(channel[1], data, 4096) == 4096);
  CHECK(read(channel[0], result, 4096) == 4096 && result[4095] == data[4095]);
}
static void file_read(void) {
  CHECK(pread(source, result, chunk, 0) == chunk && result[0] == 127 &&
        result[1] == 'E');
}
static void file_write(void) {
  data[0]++;
  CHECK(pwrite(sink, data, chunk, 0) == chunk);
}
static void anonymous(void) {
  unsigned char *p = mmap(NULL, chunk, PROT_READ | PROT_WRITE,
                          MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK(p != MAP_FAILED);
  for (unsigned j = 0; j < chunk; j += 4096) {
    CHECK(p[j] == 0);
    ((volatile unsigned char *)p)[j] = 1;
  }
  CHECK(munmap(p, chunk) == 0);
}
static void spawn(int exec) {
  int status;
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    if (exec) {
      execl("/bin/busybox", "busybox", "true", (char *)0);
      _exit(98);
    }
    data[1] = 0;
    _exit(0);
  }
  CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
        WEXITSTATUS(status) == 0 && data[1] == 7);
}
static void cow(void) { spawn(0); }
static void program(void) { spawn(1); }
static void sync_write(void) {
  data[0]++;
  CHECK(pwrite(sink, data, 4096, 0) == 4096 && fdatasync(sink) == 0);
}

static const struct {
  const char *name;
  void (*operation)(void);
  int count;
  int bytes;
} cases[] = {
    {"getpid", get_pid, 3000, 0},
    {"fstat", fdstat, 300, 0},
    {"stat_symlink", metadata, 120, 0},
    {"pipe_4k", pipe_transfer, 180, 4096},
    {"poll_ready", poll_ready, 300, 0},
    {"pread_64k", file_read, 128, chunk},
    {"pwrite_64k", file_write, 128, chunk},
    {"mmap_touch_64k", anonymous, 80, chunk},
    {"fork_cow_wait", cow, 24, 0},
    {"fork_exec_wait", program, 8, 0},
    {"udp_local_1k", udp_transfer, 100, 1024},
    {"tcp_local_512x2", tcp_roundtrip, 80, 1024},
    {"fdatasync_4k", sync_write, 6, 4096},
};

int main(void) {
  self = getpid();
  memset(data, 7, sizeof(data));
  source = open("/bin/busybox", O_RDONLY | O_CLOEXEC);
  sink = open("/var/tmp/glenda-bench", O_RDWR | O_CREAT | O_TRUNC | O_CLOEXEC,
              0600);
  CHECK(source >= 0 && sink >= 0 && pipe2(channel, O_CLOEXEC) == 0);
  file_write();
  CHECK(fsync(sink) == 0);
  for (unsigned i = 0; i < sizeof(cases) / sizeof(*cases); i++) {
    if (cases[i].operation == udp_transfer)
      sockets();
    cases[i].operation();
    for (int trial = 0; trial < 5; trial++) {
      uint64_t start = now();
      for (int j = 0; j < cases[i].count; j++)
        cases[i].operation();
      uint64_t elapsed = now() - start;
      CHECK(elapsed > 0);
      printf("GLENDA_BENCH %s %d %d %d %" PRIu64 "\n", cases[i].name, trial,
             cases[i].count, cases[i].bytes, elapsed);
      fflush(stdout);
    }
  }
  CHECK(pread(sink, result, chunk, 0) == chunk &&
        memcmp(result, data, chunk) == 0);
  CHECK(close(sink) == 0 && unlink("/var/tmp/glenda-bench") == 0);
  for (int i = 0; i < 2; i++)
    CHECK(close(channel[i]) == 0 && close(udp[i]) == 0 && close(tcp[i]) == 0);
  CHECK(close(source) == 0);
  puts("GLENDA_BENCH_DONE");
  return 0;
}
