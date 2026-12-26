/* long spawn(args, len, shared, fault). No stack write after clone3.
 * Even a libc syscall wrapper can overwrite a suspended parent's return PC. */
.text
.globl spawn
.type spawn,%function
spawn:
#if defined(__x86_64__)
    mov %rcx, %r8
    mov $435, %eax
    syscall
    test %rax, %rax
    jne 1f
    movl $42, (%rdx)
    test %r8, %r8
    jnz 2f
    mov $60, %eax
    xor %edi, %edi
    syscall
2:  mov (%rax), %eax
#elif defined(__aarch64__)
    mov x8, #435
    svc #0
    cbnz x0, 1f
    mov w4, #42
    str w4, [x2]
    cbnz x3, 2f
    mov x8, #93
    svc #0
2:  ldr w4, [x0]
#elif defined(__riscv)
    li a7, 435
    ecall
    bnez a0, 1f
    li t0, 42
    sw t0, 0(a2)
    bnez a3, 2f
    li a7, 93
    ecall
2:  lw t0, 0(zero)
#elif defined(__loongarch__)
    li.w $a7, 435
    syscall 0
    bnez $a0, 1f
    li.w $t0, 42
    st.w $t0, $a2, 0
    bnez $a3, 2f
    li.w $a7, 93
    syscall 0
2:  ld.w $t0, $zero, 0
#endif
1:
#if defined(__loongarch__)
    jr $ra
#else
    ret
#endif
.size spawn, .-spawn
.section .note.GNU-stack,"",%progbits
