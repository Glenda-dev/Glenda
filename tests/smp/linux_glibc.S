/* Debian runtime-only roots have no development CRT. Forward argc, argv,
 * the loader finalizer and the stack end to the library entry point. */
#if defined(__aarch64__) || defined(__riscv)
#include "../rseq/glibc-start.S"
#else
.text
.globl _start
.type _start,%function
_start:
#if defined(__loongarch64)
    move $a5, $a0
    move $a6, $sp
    ld.d $a1, $sp, 0
    addi.d $a2, $sp, 8
    move $a3, $zero
    move $a4, $zero
    la.local $a0, main
    bl %plt(__libc_start_main)
    break 0
#elif defined(__x86_64__)
    xor %ebp, %ebp
    mov %rdx, %r9
    pop %rsi
    mov %rsp, %rdx
    and $-16, %rsp
    push %rax
    push %rsp
    xor %r8d, %r8d
    xor %ecx, %ecx
    lea main(%rip), %rdi
    call __libc_start_main@PLT
    ud2
#else
#error Unsupported target
#endif
.size _start, .-_start
.section .note.GNU-stack,"",%progbits
#endif
