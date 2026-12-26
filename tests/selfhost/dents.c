#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(c)                                                               \
  do {                                                                         \
    if (!(c)) {                                                                \
      perror(#c);                                                              \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
enum { page = 4096, repeats = 8, files = 64 };
static _Alignas(page) unsigned char data[page], reference[65536];
static int advanced;
static uint64_t now(void) {
  struct timespec ts;
  CHECK(!clock_gettime(CLOCK_MONOTONIC, &ts));
  return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static long read_dir(int fd, void *dst, size_t count) {
  return syscall(SYS_getdents64, fd, dst, count);
}
static off_t cookie(const void *record) {
  off_t v;
  memcpy(&v, (const unsigned char *)record + 8, 8);
  return v;
}
static void reset(int fd) { CHECK(lseek(fd, 0, SEEK_SET) == 0); }
static void dot(int fd, const char *name) {
  CHECK(read_dir(fd, data, 24) == 24 && !strcmp((char *)data + 19, name));
  CHECK(lseek(fd, 0, SEEK_CUR) == cookie(data));
}
static void boundaries(int fd) {
  int other = dup(fd);
  CHECK(other >= 0);
  unsigned char *map = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE,
                            MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK(map != MAP_FAILED);
  unsigned char *end = map + page;
  for (int i = 0; i < 2; i++) {
    CHECK(!mprotect(end, page, i ? PROT_NONE : PROT_READ));
    reset(fd);
    for (int count = 0; count <= 23; count += 23) {
      CHECK(read_dir(other, end, count) == -1 && errno == EINVAL);
      CHECK(lseek(fd, 0, SEEK_CUR) == 0);
    }
    for (int back = 0; back <= 8; back += 8) {
      reset(fd);
      dot(other, ".");
      off_t before = cookie(data);
      CHECK(read_dir(fd, end - back, page) == -1 && errno == EFAULT);
      off_t after = lseek(other, 0, SEEK_CUR);
      CHECK(after >= before);
      // Replay checks the exact number of legacy skips on each build.
      if (after != before) {
        advanced++;
        CHECK(lseek(other, before, SEEK_SET) == before);
      }
      dot(fd, "..");
    }
    reset(fd);
    CHECK(read_dir(other, end - 24, page) == 24 &&
          !strcmp((char *)end - 5, "."));
    CHECK(lseek(fd, 0, SEEK_CUR) == cookie(end - 24));
    dot(fd, "..");
  }
  CHECK(!munmap(map, 2 * page) && !close(other));
  reset(fd);
}
static int scan(int fd, int save, int *calls, size_t limit) {
  reset(fd);
  size_t total = 0;
  int entries = 0;
  off_t previous = 0;
  for (;;) {
    long n = read_dir(fd, data, limit);
    (*calls)++;
    CHECK(n >= 0 && (size_t)n <= limit && total + n <= sizeof reference);
    if (!n)
      break;
    for (long j = 0; j < n;) {
      unsigned char *r = data + j;
      CHECK(n - j >= 24);
      unsigned len = r[16] + 256u * r[17];
      CHECK(len >= 24 && len <= 280 && len % 8 == 0 && len <= n - j &&
            cookie(r) > previous);
      size_t name = strnlen((char *)r + 19, len - 19);
      CHECK(name > 0 && name <= 255 && ((name + 27) & ~(size_t)7) == len);
      for (size_t k = 19 + name; k < len; k++)
        CHECK(!r[k]);
      previous = cookie(r);
      entries++;
      j += len;
    }
    if (save)
      memcpy(reference + total, data, n);
    else
      CHECK(!memcmp(reference + total, data, n));
    total += n;
  }
  return entries;
}
static void bench(int fd, int kind) {
  int calls = 0;
  int count = scan(fd, 1, &calls, 280);
  CHECK(count > 8 && (kind == 0 || count == files + 2));
  CHECK(read_dir(fd, data, 0) == 0 && read_dir(fd, data, page) == 0);
  CHECK(scan(fd, 0, &calls, 279) == count);
  for (int t = 0; t < 5; t++) {
    calls = 0;
    uint64_t start = now();
    for (int j = 0; j < repeats; j++)
      CHECK(scan(fd, 0, &calls, page) == count);
    printf("DENTS_SAMPLE %d %d %d %d %llu\n", kind, t, count * repeats, calls,
           (unsigned long long)(now() - start));
  }
}
static void create(int fd, const char *name) {
  int file = openat(fd, name, O_CREAT | O_EXCL | O_WRONLY, 0600);
  CHECK(file >= 0 && !close(file));
}
// Observe raw register-width arguments on both images. Reset before each
// directory read because a legacy oversized count can consume a record.
static long observe(unsigned long fd, void *dst, unsigned long count) {
  long n = syscall(SYS_getdents64, fd, dst, count);
  return n < 0 ? -errno : n;
}
static void widths(int fd, int pipefd) {
  const unsigned long high = 1UL << 32;
  int file = open("/bin/busybox", O_RDONLY);
  int path = open("/bin", O_PATH | O_DIRECTORY);
  CHECK(file >= 0 && path >= 0);
  long values[13];
  const unsigned long counts[] = {0,         23, high,     high + 23,
                                  high + 24, 24, high + 24};
  for (unsigned i = 0; i < 7; i++) {
    reset(fd);
    values[i] = observe(fd + (i >= 5 ? high : 0), data, counts[i]);
  }
  reset(fd);
  values[7] = observe(fd, NULL, 0);
  values[8] = observe(fd, NULL, high + 23);
  reset(fd);
  values[9] = observe(file, data, 0);
  values[10] = observe(pipefd, NULL, 0);
  values[11] = observe(path, data, 0);
  values[12] = observe(~0UL, NULL, 0);
  CHECK(!close(file) && !close(path));
  printf("DENTS_WIDTH");
  for (unsigned i = 0; i < 13; i++)
    printf(" %ld", values[i]);
  putchar('\n');
}
int main(void) {
  int pipefd[2];
  CHECK(!pipe(pipefd));
  CHECK(read_dir(pipefd[0], data, page) == -1 && errno == ENOTDIR);

  CHECK(read_dir(-1, data, 0) == -1 && errno == EBADF);
  int proc = open("/proc", O_DIRECTORY | O_RDONLY);
  CHECK(proc >= 0);
  boundaries(proc);
  int calls = 0;
  CHECK(scan(proc, 1, &calls, page) > 2 && read_dir(proc, data, page) == 0 &&
        !close(proc));
  int bin = open("/bin", O_DIRECTORY | O_RDONLY);
  CHECK(bin >= 0);
  widths(bin, pipefd[0]);
  CHECK(!close(pipefd[0]) && !close(pipefd[1]));
  boundaries(bin);
  bench(bin, 0);
  printf("DENTS_EOF %ld %ld\n", observe(bin, NULL, 0),
         observe(bin, NULL, 1UL << 32));
  CHECK(!close(bin));
  CHECK(!mkdir("/run/dents", 0700));
  int fd = open("/run/dents", O_DIRECTORY | O_RDONLY);
  CHECK(fd >= 0);
  boundaries(fd);
  char name[256];
  memset(name, 'x', 255);
  name[255] = 0;
  long n = read_dir(fd, data, 48);
  CHECK((n == 24 || n == 48) && !strcmp((char *)data + 19, "."));
  if (n == 24)
    dot(fd, "..");
  else
    CHECK(!strcmp((char *)data + 43, ".."));
  CHECK(read_dir(fd, data, page) == 0);
  create(fd, name);
  CHECK(read_dir(fd, data, 279) == -1 && errno == EINVAL);
  reset(fd);
  n = read_dir(fd, data, 279);
  CHECK(n == 24 || n == 48);
  if (n == 24)
    dot(fd, "..");
  CHECK(read_dir(fd, data, 279) == -1 && errno == EINVAL);
  CHECK(read_dir(fd, data, 280) == 280 && !strcmp((char *)data + 19, name));
  CHECK(!unlinkat(fd, name, 0));
  for (int i = 0; i < files; i++) {
    snprintf(name, sizeof name, "item%03d", i);
    create(fd, name);
  }
  bench(fd, 1);
  reset(fd);
  dot(fd, ".");
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    dot(fd, "..");
    CHECK(!renameat(fd, "item063", fd, "changed"));
    _exit(0);
  }
  int status;
  CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
        !WEXITSTATUS(status));
  uint64_t seen = 0;
  for (int i = 0; i < files; i++) {
    CHECK(read_dir(fd, data, 32) == 32);
    char *s = (char *)data + 19;
    int index;
    if (!strcmp(s, "changed"))
      index = 63;
    else
      CHECK(sscanf(s, "item%d", &index) == 1 && index >= 0 && index < 63);
    CHECK(!(seen & (UINT64_C(1) << index)));
    seen |= UINT64_C(1) << index;
    CHECK(!unlinkat(fd, s, 0));
  }
  CHECK(seen == UINT64_MAX && read_dir(fd, data, page) == 0 &&
        read_dir(fd, data, page) == 0);
  CHECK(!close(fd) && !rmdir("/run/dents"));
  printf("DENTS_ADVANCED %d\n", advanced);
  puts("GLENDA_DENTS_PASS");
  return 0;
}
