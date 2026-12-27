// EL1h -> EL1h. CPU0 has one registered stack and one private host anchor.
// SP_EL0 is unavailable to the trusted adapter. EL0 uses another vector set.
.section .text,"ax"
.arch_extension fp
.arch_extension simd
.balign 2048
.Ltrusted_vectors:
.rept 5
    b glenda_aarch64_vectors_vector
    .balign 128
.endr
    b .Ltrusted_irq
    .balign 128
.rept 10
    b glenda_aarch64_vectors_vector
    .balign 128
.endr

.globl glenda_khi_run
.hidden glenda_khi_run
glenda_khi_run:
    sub sp, sp, #672
    .irp n, 18,19,20,21,22,23,24,25,26,27,28,29,30
    str x\n, [sp, #8*(\n-18)]
    .endr
    str x0, [sp, #104]
    mrs x2, vbar_el1
    mrs x3, sp_el0
    stp x2, x3, [sp, #112]
    mrs x2, tpidr_el0
    mrs x3, cpacr_el1
    stp x2, x3, [sp, #128]
    mov x2, #0x300000
    msr cpacr_el1, x2
    isb
    mrs x2, fpcr
    mrs x3, fpsr
    stp x2, x3, [sp, #144]
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    str q\n, [sp, #160+16*\n]
    .endr
    mov x2, sp
    msr sp_el0, x2
    adr x2, .Ltrusted_vectors
    msr vbar_el1, x2
    ldr x2, [x0, #{pc}]
    msr elr_el1, x2
    ldr x2, [x0, #{tls}]
    msr tpidr_el0, x2
    ldr x2, [x0, #{flags}]
    and x2, x2, #0xf0000000
    mov x3, #0x345
    orr x2, x2, x3
    msr spsr_el1, x2
    ldr w2, [x0, #{fpcr}]
    msr fpcr, x2
    ldr w2, [x0, #{fpsr}]
    msr fpsr, x2
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    ldr q\n, [x0, #{fp}+16*\n]
    .endr
    ldr x2, [x0, #248]
    mov sp, x2
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,0
    ldr x\n, [x0, #8*\n]
    .endr
    eret

.Ltrusted_irq:
    stp x0, x1, [sp, #-16]!
    mrs x0, sp_el0
    ldr x0, [x0, #104]
    .irp n, 2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    str x\n, [x0, #8*\n]
    .endr
    ldp x2, x3, [sp], #16
    stp x2, x3, [x0]
    mov x2, sp
    str x2, [x0, #248]
    mrs x2, elr_el1
    str x2, [x0, #{pc}]
    mrs x2, tpidr_el0
    str x2, [x0, #{tls}]
    mrs x2, spsr_el1
    str x2, [x0, #{flags}]
    mrs x2, fpcr
    str w2, [x0, #{fpcr}]
    mrs x2, fpsr
    str w2, [x0, #{fpsr}]
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    str q\n, [x0, #{fp}+16*\n]
    .endr
    mov x1, #1
    b .Ltrusted_out

.globl glenda_khi_return
.hidden glenda_khi_return
glenda_khi_return:
    msr daifset, #2
    // A normal return must reach the registered top with its entry TLS.
    // Sample both before restoring the supervisor's own registers.
    mrs x2, sp_el0
    ldr x2, [x2, #104]
    mov x3, sp
    str x3, [x2, #248]
    mrs x3, tpidr_el0
    str x3, [x2, #{tls}]
    mov x1, #0
.Ltrusted_out:
    clrex
    mrs x2, sp_el0
    mov sp, x2
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    ldr q\n, [sp, #160+16*\n]
    .endr
    ldp x2, x3, [sp, #144]
    msr fpcr, x2
    msr fpsr, x3
    ldp x2, x3, [sp, #128]
    msr tpidr_el0, x2
    msr cpacr_el1, x3
    ldp x2, x3, [sp, #112]
    msr vbar_el1, x2
    msr sp_el0, x3
    isb
    .irp n, 18,19,20,21,22,23,24,25,26,27,28,29,30
    ldr x\n, [sp, #8*(\n-18)]
    .endr
    add sp, sp, #672
    ret

// Bounded, position-independent external ABI test application. No kernel
// continuation is exposed to user mode. Reaching BRK is an error.
.balign 16
.globl glenda_khi_app
.hidden glenda_khi_app
glenda_khi_app:
    mov x19, x0
    mov x16, #-89
    svc #0x80
    cbnz x0, 1f
    mov x1, #2
    sub x2, x19, #8
    mov x16, #-43
    svc #0x80
    cbnz x0, 1f
    ldur x1, [x19, #-8]
    cmp x1, #1
    b.ne 1f
    sub x2, x19, #16
    mov x16, #-43
    svc #0x80
    cbnz x0, 1f
    ldur x1, [x19, #-16]
    cmp x1, #3
    b.ne 1f
    mov x16, #0
    svc #0x80
1:  brk #0
.globl glenda_khi_app_end
.hidden glenda_khi_app_end
glenda_khi_app_end:
