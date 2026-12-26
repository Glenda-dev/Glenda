// Run under the Alpine dynamic linker in a disposable Glenda guest.
#define _GNU_SOURCE
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr)                                                            \
  do {                                                                         \
    if (!(expr)) {                                                             \
      dprintf(2, "translation failure at %d: %s\n", __LINE__, #expr);          \
      _exit(1);                                                                \
    }                                                                          \
  } while (0)

enum { page = 4096, rw = PROT_READ | PROT_WRITE, rx = PROT_READ | PROT_EXEC };
typedef int (*entry)(void);

// mov w0, #n; ret or addi a0, zero, n; ret
static void publish(void *base, unsigned n) {
  CHECK(mprotect(base, page, rw) == 0);
  volatile uint32_t *insn = base;
#if defined(__aarch64__)
  insn[0] = 0x52800000 | n << 5;
  insn[1] = 0xd65f03c0;
#elif defined(__riscv)
  insn[0] = 0x513 | n << 20;
  insn[1] = 0x8067;
#elif defined(__loongarch64)
  insn[0] = 0x03800004 | n << 10; // ori a0, zero, n
  insn[1] = 0x4c000020;            // jirl zero, ra, 0
#elif defined(__x86_64__)
  // mov imm32, %eax followed by ret in little-endian instruction order.
  insn[0] = 0xb8 | n << 8;
  insn[1] = n >> 24 | 0xc300;
#else
#error unsupported guest
#endif
  CHECK(mprotect(base, page, rx) == 0);
  CHECK(((entry)base)() == (int)n);
}

static void expect_fault(void *base, int op) {
  volatile uint32_t *word = base;
  pid_t id = fork();
  CHECK(id >= 0);
  if (!id) {
    if (op == 0) {
      publish(base, 42);
      CHECK(mprotect(base, page, rw) == 0);
      ((entry)base)(); // stale X
    } else {
      *word = 123;
      CHECK(*word == 123 && getpid() != 0);
      if (op == 1) {
        CHECK(mprotect(base, page, PROT_READ) == 0);
        *word = 456; // stale W
      } else {
        if (op == 2)
          CHECK(mprotect(base, page, PROT_NONE) == 0);
        else
          CHECK(munmap(base, page) == 0);
        (void)*word; // stale R
      }
    }
    _exit(2);
  }
  int status;
  CHECK(waitpid(id, &status, 0) == id);
  CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGSEGV);
}

int main(void) {
  int flags = MAP_ANONYMOUS | MAP_PRIVATE;
  void *base = mmap(NULL, page, rw, flags, -1, 0);
  CHECK(base != MAP_FAILED);
  printf("GLENDA_TRANSLATION_ADDRESS %p\n", base);
  CHECK(fflush(stdout) == 0);
  volatile uint32_t *word = base;
  for (int i = 0; i < 4; ++i)
    expect_fault(base, i);
  // A writable .bss segment also exercises ELF mapping and relocation.
  static int channel[2];
  CHECK(pipe(channel) == 0);
  for (unsigned i = 1; i <= 32; ++i) {
    CHECK(*word == 0);
    *word = i;
    unsigned other = i + 100;
    CHECK(write(channel[1], &other, sizeof(other)) == sizeof(other));
    pid_t id = fork();
    CHECK(id >= 0);
    if (!id) {
      CHECK(*word == i);
      // Kernel copyout must break sharing, even if user code did not write.
      CHECK(read(channel[0], base, sizeof(other)) == sizeof(other));
      CHECK(*word == other);
      publish(base, other);
      publish(base, other + 1);
      _exit(0);
    }
    int status;
    CHECK(waitpid(id, &status, 0) == id && status == 0);
    CHECK(*word == i);
    *word = other;
    CHECK(mmap(base, page, rw, flags | MAP_FIXED, -1, 0) == base);
    CHECK(*word == 0);
  }
  CHECK(munmap(base, page) == 0);
  CHECK(close(channel[0]) == 0 && close(channel[1]) == 0);
  puts("GLENDA_TRANSLATION_PASS");
  return 0;
}
