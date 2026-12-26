// C ABI (H, M, P0, P1, P2, P3, out[3]). Preserve all three results.
.text
.globl glenda_invoke
glenda_invoke:
#if defined(__x86_64__)
    mov %rcx, %r10
    mov $0x474c0001, %eax
    syscall
    mov 8(%rsp), %rcx
    mov %rax, (%rcx)
    mov %rdx, 8(%rcx)
    mov %r8, 16(%rcx)
    ret
#elif defined(__aarch64__)
    mov x8, #1
    movk x8, #0x474c, lsl #16
    svc #0
    stp x0, x1, [x6]
    str x2, [x6, #16]
    ret
#elif defined(__riscv)
    li a7, 0x474c0001
    ecall
    sd a0, 0(a6)
    sd a1, 8(a6)
    sd a2, 16(a6)
    ret
#elif defined(__loongarch64)
    li.d $a7, 0x474c0001
    syscall 0
    st.d $a0, $a6, 0
    st.d $a1, $a6, 8
    st.d $a2, $a6, 16
    jr $ra
#else
#error Unsupported ISA
#endif
