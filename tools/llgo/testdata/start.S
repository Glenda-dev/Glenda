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
#elif defined(__loongarch64)
  bl check
  li.w $a7,93
  syscall 0
#elif defined(__riscv)
  call check
  li a7, 93
  ecall
#else
#error Unsupported test target
#endif
#ifdef GLENDA_RECEIVE
// Fail closed on panic, nil dereference or foreign unwind.
.globl probe_fatal
.globl _Unwind_Resume
.globl __llgo_eh_personality
.globl runtime.checkNil
probe_fatal:
_Unwind_Resume:
__llgo_eh_personality:
runtime.checkNil:
#ifdef __x86_64__
  mov $110, %edi
  mov $60, %eax
  syscall
#elif defined(__aarch64__)
  mov x0, #110
  mov x8, #93
  svc #0
#elif defined(__loongarch64)
  li.w $a0,110
  li.w $a7,93
  syscall 0
#elif defined(__riscv)
  li a0, 110
  li a7, 93
  ecall
#endif
#else
.balign 16
.globl glenda_entry
glenda_entry:
.incbin "entry.bin"
#endif
