// Capture B0..B3 before the first call. The application defines glenda_main.
.section .text.entry,"ax"
.globl _start
_start:
#if defined(__x86_64__)
    push %rcx
    push %rdx
    push %rsi
    push %rdi
    mov %rsp, %rdi
    call glenda_main
    ud2
#elif defined(__aarch64__)
    stp x0, x1, [sp, #-32]!
    stp x2, x3, [sp, #16]
    mov x0, sp
    bl glenda_main
    brk #0
#elif defined(__riscv)
    addi sp, sp, -32
    sd a0, 0(sp)
    sd a1, 8(sp)
    sd a2, 16(sp)
    sd a3, 24(sp)
    mv a0, sp
    call glenda_main
    unimp
#elif defined(__loongarch64)
    addi.d $sp, $sp, -32
    st.d $a0, $sp, 0
    st.d $a1, $sp, 8
    st.d $a2, $sp, 16
    st.d $a3, $sp, 24
    move $a0, $sp
    bl glenda_main
    break 0
#else
#error Unsupported ISA
#endif
