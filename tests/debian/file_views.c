#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/mount.h>
#include <sys/wait.h>
#include <unistd.h>

#define STR1(x) #x
#define STR(x) STR1(x)
#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x)) {                                                                \
      static const char msg[] = "VIEWS FAIL line=" STR(__LINE__) "\n";         \
      write(2, msg, sizeof(msg) - 1);                                          \
      _exit(1);                                                                \
    }                                                                          \
  } while (0)
enum { PAGE = 4096, MB = 1 << 20, COUNT = 144 };
static unsigned char input[MB];
static const char file[] = "/root/views.db";

static unsigned char *view(int fd, size_t count, off_t pos, int prot) {
  void *p = mmap(NULL, count, prot, MAP_PRIVATE, fd, pos);
  CHECK(p != MAP_FAILED);
  return p;
}

static void child_checks(unsigned char *p, unsigned char *prior) {
  pid_t child = fork();
  CHECK(child >= 0);
  if (!child) {
    CHECK(mprotect(p, PAGE, PROT_READ | PROT_WRITE) == 0);
    p[0] = 42;
    CHECK(p[0] == 42 && prior[0] == 7);
    _exit(0);
  }
  int status;
  CHECK(waitpid(child, &status, 0) == child && status == 0);
  CHECK(p[0] == 7 && prior[0] == 7);
}

static void versions(void) {
  int fd = open(file, O_RDWR | O_CREAT | O_EXCL, 0600);
  CHECK(fd >= 0 && write(fd, input, MB) == MB);
  unsigned char *a = view(fd, PAGE, 0, PROT_READ);
  unsigned char *b = view(fd, PAGE, 0, PROT_READ | PROT_EXEC);
  unsigned char *c = view(fd, PAGE, PAGE, PROT_READ);
  CHECK(!memcmp(c, input + PAGE, PAGE));
  child_checks(b, a);
  CHECK(mprotect(b, PAGE, PROT_READ | PROT_WRITE) == 0);
  b[0] = 13;
  CHECK(a[0] == 7 && b[0] == 13);
  unsigned char *rw = view(fd, PAGE, 0, PROT_READ | PROT_WRITE);
  rw[1] = 19;
  CHECK(a[1] == input[1]);
  CHECK(munmap(rw, PAGE) == 0);
  unsigned char *shared =
      mmap(NULL, PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  CHECK(shared != MAP_FAILED);
  shared[2] = 31;
  unsigned char actual;
  CHECK(msync(shared, PAGE, MS_SYNC) == 0);
  CHECK(pread(fd, &actual, 1, 2) == 1 && actual == 31);
  CHECK(a[2] == input[2] && b[2] == input[2]);
  CHECK(munmap(shared, PAGE) == 0);
  CHECK(pwrite(fd, input + 2, 1, 2) == 1);
  int wo = open(file, O_WRONLY);
  CHECK(wo >= 0 &&
        mmap(NULL, PAGE, PROT_READ, MAP_PRIVATE, wo, 0) == MAP_FAILED);
  CHECK(close(wo) == 0);
  // A denied read and an unrelated tmpfs read cannot inherit an ext4 hint.
  CHECK(mount("tmpfs", "/tmp", "tmpfs", MS_NODEV, NULL) == 0);
  int tmp = open("/tmp/fallback", O_RDWR | O_CREAT | O_EXCL, 0600);
  CHECK(tmp >= 0 && write(tmp, input + PAGE, PAGE) == PAGE);
  unsigned char *other = view(tmp, PAGE, 0, PROT_READ);
  CHECK(!memcmp(other, input + PAGE, PAGE));
  CHECK(munmap(other, PAGE) == 0 && close(tmp) == 0);
  CHECK(unlink("/tmp/fallback") == 0 && umount("/tmp") == 0);
  // Same inode, length and possibly timestamps. Compare through the final byte.
  CHECK(pwrite(fd, "Z", 1, PAGE - 1) == 1);
  unsigned char *changed = view(fd, PAGE, 0, PROT_READ);
  CHECK(!memcmp(changed, input, PAGE - 1) && changed[PAGE - 1] == 'Z');
  CHECK(ftruncate(fd, 37) == 0 && pwrite(fd, "R", 1, 0) == 1);
  unsigned char *small = view(fd, 2 * PAGE, 0, PROT_READ);
  CHECK(small[0] == 'R');
  for (int i = 37; i < 2 * PAGE; ++i)
    CHECK(!small[i]);
  CHECK(close(fd) == 0 && unlink(file) == 0);
  fd = open(file, O_RDWR | O_CREAT | O_EXCL, 0600);
  CHECK(fd >= 0 && write(fd, input, MB) == MB && fsync(fd) == 0);
  unsigned char *fresh = view(fd, PAGE, 0, PROT_READ);
  CHECK(!memcmp(fresh, input, PAGE));
  CHECK(munmap(a, PAGE) == 0 && munmap(b, PAGE) == 0 && munmap(c, PAGE) == 0);
  CHECK(munmap(small, 2 * PAGE) == 0 && munmap(changed, PAGE) == 0);
  CHECK(munmap(fresh, PAGE) == 0 && close(fd) == 0);
}

static void aliases(void);

static void pressure(void) {
  // A 2 GiB VM exposes different grants for different root volume sizes.
  // Use the observed admission limit and hold all but 32 MiB under load.
  enum { LIMIT = 2048, SPARE = 32 };
  static void *p[LIMIT];
  size_t n = 0;
  int fd = open(file, O_RDONLY);
  CHECK(fd >= 0);
  unsigned char *guard =
      mmap(NULL, MB + PAGE, PROT_NONE, MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
  CHECK(guard != MAP_FAILED);
  CHECK(mmap(guard, PAGE, PROT_READ | PROT_WRITE,
             MAP_ANONYMOUS | MAP_PRIVATE | MAP_FIXED, -1, 0) == guard);
  guard[0] = 33;
  for (; n < LIMIT; n++) {
    p[n] = mmap(NULL, MB, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS,
                -1, 0);
    if (p[n] == MAP_FAILED)
      break;
    unsigned char *data = p[n];
    CHECK(!data[0] && !data[MB - 1]);
    data[0] = 99;
  }
  CHECK(n > 96 && n < LIMIT && errno == ENOMEM);
  // Admission must fail before MAP_FIXED removes any previous translation.
  CHECK(mmap(guard, MB + PAGE, PROT_READ, MAP_PRIVATE | MAP_FIXED, fd, 0) ==
        MAP_FAILED);
  CHECK(errno == ENOMEM && guard[0] == 33);
  for (size_t i = n - SPARE; i < n; i++)
    CHECK(munmap(p[i], MB) == 0);
  aliases();
  for (size_t i = n - SPARE; i < n; i++) {
    p[i] = mmap(NULL, MB, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS,
                -1, 0);
    CHECK(p[i] != MAP_FAILED);
  }
  CHECK(mmap(NULL, MB, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1,
             0) == MAP_FAILED &&
        errno == ENOMEM);
  CHECK(munmap(guard, MB + PAGE) == 0 && close(fd) == 0);
  for (size_t i = 0; i < n; i++)
    CHECK(munmap(p[i], MB) == 0);
}

static void aliases(void) {
  unsigned char *p[COUNT];
  int fd = open(file, O_RDONLY);
  CHECK(fd >= 0);
  // More views than the remaining 32 MiB. The same clean bytes must
  // share physical frames; adding write permission must split on store.
  for (int i = 0; i < COUNT; ++i) {
    p[i] = view(fd, MB, 0, PROT_READ);
    CHECK(p[i][0] == 7 && p[i][MB - 1] == input[MB - 1]);
  }
  CHECK(close(fd) == 0);
  for (int i = 0; i < COUNT; ++i) {
    CHECK(mprotect(p[i], PAGE, PROT_READ | PROT_WRITE) == 0);
    CHECK(p[i][0] == 7);
    p[i][0] = i + 1;
  }
  for (int i = 0; i < COUNT; ++i) {
    CHECK(p[i][0] == i + 1 && munmap(p[i], MB) == 0);
  }
}

int main(int argc, char **argv) {
  for (int i = 0; i < MB; ++i)
    input[i] = 7 + (i / PAGE) + 3 * i;
  if (argc == 1) {
    versions();
    execl(argv[0], argv[0], "after", NULL);
    CHECK(0);
  }
  CHECK(argc == 2 && !strcmp(argv[1], "after"));
  pressure();
  CHECK(unlink(file) == 0);
  puts("VIEWS-PASS");
  return 0;
}
