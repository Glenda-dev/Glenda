// Invoke the freestanding test harness and return its status to QEMU.
.text
.globl _start
_start:
#ifdef __x86_64__
  call check
  mov %eax, %edi
  mov $60, %eax
  syscall
#elif defined(__aarch64__)
  bl check
  mov x8, #93
  svc #0
#elif defined(__riscv)
  call check
  li a7, 93
  ecall
#else
#error Unsupported test target
#endif
.balign 16
.globl glenda_entry
glenda_entry:
.incbin "entry.bin"
