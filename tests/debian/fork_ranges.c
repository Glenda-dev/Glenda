#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

#define STR1(x) #x
#define STR(x) STR1(x)
#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x)) {                                                                \
      static const char m[] = "RANGES FAIL line=" STR(__LINE__) "\n";          \
      write(2, m, sizeof(m) - 1);                                              \
      _exit(1);                                                                \
    }                                                                          \
  } while (0)

enum { P = 4096, BIG = 512 * P, SPAN = 4 * BIG };
static void inaccessible(unsigned char *p) {
  int pipes[2];
  CHECK(pipe(pipes) == 0);
  CHECK(write(pipes[1], p, 1) == -1 && errno == EFAULT);
  CHECK(close(pipes[0]) == 0 && close(pipes[1]) == 0);
}

static void hole(unsigned char *p) {
  CHECK(mprotect(p, P, PROT_READ) == -1 && errno == ENOMEM);
}

static void roundtrip(unsigned long center, int marker) {
  unsigned char *start = (unsigned char *)(uintptr_t)(center - 2 * BIG);
  // Four adjacent level-21 guards. Split only the inner pair.
  CHECK(mmap(start, SPAN, PROT_NONE,
             MAP_ANONYMOUS | MAP_PRIVATE | MAP_FIXED_NOREPLACE, -1,
             0) == start);
  unsigned char *m = start + 2 * BIG;
  CHECK(mprotect(m - P, 3 * P, PROT_READ | PROT_WRITE) == 0);
  CHECK(!m[-P] && !m[0] && !m[P]);
  m[-P] = marker;
  m[P] = marker + 1;
  CHECK(munmap(m, P) == 0);
  hole(m);
  inaccessible(m - 2 * P);
  inaccessible(m + BIG);
  // First and last slots in the split tables must survive sparse runs.
  CHECK(mprotect(m - BIG, P, PROT_READ | PROT_WRITE) == 0);
  CHECK(mprotect(m + BIG - P, P, PROT_READ | PROT_WRITE) == 0);
  m[-BIG] = 17;
  m[BIG - P] = 18;
  unsigned char *shared =
      mmap(NULL, P, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
  CHECK(shared != MAP_FAILED);
  for (int i = 0; i < 4; i++) {
    pid_t kid = fork();
    CHECK(kid >= 0);
    if (!kid) {
      CHECK(m[-BIG] == 17 && m[BIG - P] == 18 && m[-P] == marker &&
            m[P] == marker + 1);
      hole(m);
      inaccessible(m - 2 * P);
      inaccessible(m + BIG);
      m[-P] = 0xee;
      m[P] = 0xdd;
      m[-BIG] = 0xcc;
      m[BIG - P] = 0xbb;
      CHECK(mmap(m, P, PROT_READ | PROT_WRITE,
                 MAP_FIXED_NOREPLACE | MAP_PRIVATE | MAP_ANONYMOUS, -1,
                 0) == m);
      CHECK(!*m);
      CHECK(mprotect(m + BIG, P, PROT_READ | PROT_WRITE) == 0 && !m[BIG]);
      m[BIG] = 0x77;
      *shared = i + 1;
      if (i & 1) {
        execl("/usr/bin/true", "true", NULL);
        CHECK(0);
      }
      _exit(0);
    }
    int status;
    CHECK(waitpid(kid, &status, 0) == kid && status == 0);
    CHECK(*shared == i + 1);
    CHECK(m[-BIG] == 17 && m[BIG - P] == 18 && m[-P] == marker &&
          m[P] == marker + 1);
    hole(m);
    inaccessible(m + BIG);
  }
  CHECK(munmap(shared, P) == 0);
  CHECK(munmap(start, SPAN) == 0);
  hole(m - P);
  hole(start);
  hole(m + BIG);
  CHECK(mmap(start, SPAN, PROT_NONE,
             MAP_ANONYMOUS | MAP_PRIVATE | MAP_FIXED_NOREPLACE, -1,
             0) == start);
  CHECK(mprotect(m - P, 3 * P, PROT_READ | PROT_WRITE) == 0);
  CHECK(!m[-P] && !m[0] && !m[P]);
  CHECK(munmap(start, SPAN) == 0);
}

int main(void) {
  roundtrip(32UL << 30, 21);
  roundtrip((32UL << 30) + 3 * BIG, 31);
  roundtrip(32UL << 30, 41);
  puts("RANGES-PASS");
  return 0;
}
