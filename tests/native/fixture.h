// QEMU user-mode fixture only. Supply the actual application's four arguments
// and emulate Invoke at its C boundary. No target service is exercised here.
typedef unsigned long U;
typedef unsigned char Byte;
#if defined(__x86_64__)
#define MACHINE 62
#elif defined(__aarch64__)
#define MACHINE 183
#elif defined(__riscv)
#define MACHINE 243
#else
#define MACHINE 258
#endif

static _Noreturn void finish(U code) {
#if defined(__x86_64__)
  __asm__ volatile("syscall" : : "a"(60), "D"(code));
#elif defined(__aarch64__)
  register U arg __asm__("x0") = code;
  __asm__ volatile("mov x8, #93; svc #0" : : "r"(arg) : "x8");
#elif defined(__riscv)
  register U arg __asm__("a0") = code;
  __asm__ volatile("li a7, 93; ecall" : : "r"(arg) : "a7");
#else
  register U arg __asm__("$a0") = code;
  __asm__ volatile("li.d $a7, 93; syscall 0" : : "r"(arg) : "$a7");
#endif
  __builtin_unreachable();
}
