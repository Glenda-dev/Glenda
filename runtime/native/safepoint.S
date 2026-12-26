// ReadClock(space,0,0,0,0). The ordinary Invoke return instruction has
// one registered address. Live values follow each target's C ABI.
.section .safepoint,"ax"
#ifdef GLENDA_DSO
.hidden glenda_safepoint
#define glenda_resume __glenda_resume
.type glenda_resume,%function
#endif
.global glenda_safepoint
.global glenda_resume
glenda_safepoint:
#if defined(__x86_64__)
    mov %rcx, %r10
    mov $0x474c0001, %eax
    .org 30,0x90
    syscall
glenda_resume:
    ret
#elif defined(__aarch64__)
    mov x8, #1
    movk x8, #0x474c, lsl #16
    .rept 5
    nop
    .endr
    svc #0
glenda_resume:
    ret
#elif defined(__riscv)
    .option push
    .option norvc
    lui a7, 0x474c0
    addi a7, a7, 1
    .rept 5
    nop
    .endr
    ecall
glenda_resume:
    ret
    .option pop
#elif defined(__loongarch64)
    lu12i.w $a7, 0x474c0
    ori $a7, $a7, 1
    .rept 5
    nop
    .endr
    syscall 0
glenda_resume:
    jr $ra
#else
#error Unsupported ISA
#endif
#ifdef GLENDA_DSO
.size glenda_resume, .-glenda_resume
#endif
