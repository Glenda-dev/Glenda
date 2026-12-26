/* Debian runtime fixtures have the loader and libc but no development CRT.
 * Pass the original argv and dynamic loader finalizer to glibc. */
.text
.globl _start
.type _start,%function
_start:
#if defined(__aarch64__)
    mov x5, x0
    mov x6, sp
    ldr x1, [sp]
    add x2, sp, #8
    mov x3, xzr
    mov x4, xzr
    adr x0, main
    bl __libc_start_main
    brk #0
#elif defined(__riscv)
    mv a5, a0
    mv a6, sp
    ld a1, 0(sp)
    addi a2, sp, 8
    li a3, 0
    li a4, 0
    lla a0, main
    call __libc_start_main
    ebreak
#else
#error unsupported cross target
#endif
.size _start, .-_start
.section .note.GNU-stack,"",%progbits
