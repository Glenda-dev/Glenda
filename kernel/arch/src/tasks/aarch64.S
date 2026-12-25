.section .text,"ax"
.arch_extension fp
.arch_extension simd
.arch_extension pan
.balign 2048
.Ltask_vectors:
.rept 8
    b glenda_aarch64_vectors_vector
    .balign 128
.endr
    b .Ltask_sync
    .balign 128
    b .Ltask_irq
    .balign 128
.rept 6
    b glenda_aarch64_vectors_vector
    .balign 128
.endr

.globl glenda_task_run
.hidden glenda_task_run
glenda_task_run:
    sub sp, sp, #256
    .irp n, 18,19,20,21,22,23,24,25,26,27,28,29,30
    str x\n, [sp, #8*(\n-18)]
    .endr
    str x0, [sp, #104]
    mrs x2, ttbr0_el1
    mrs x3, vbar_el1
    stp x2, x3, [sp, #128]
    mrs x2, sp_el0
    mrs x3, tpidr_el0
    stp x2, x3, [sp, #144]
    mrs x2, cpacr_el1
    mrs x3, daif
    stp x2, x3, [sp, #160]
    mov x2, #0x300000
    msr cpacr_el1, x2
    isb
    mrs x2, fpcr
    mrs x3, fpsr
    stp x2, x3, [sp, #176]
    .irp n, 8,9,10,11,12,13,14,15
    str d\n, [sp, #192+8*(\n-8)]
    .endr

    // The inactive kernel root has an entirely invalid low half. When PAN
    // is absent, the previous ASID 0 translations were retired at trap exit.
    ldr x2, [sp, #128]
    tbnz x2, #48, 1f
    msr ttbr0_el1, x1
    b 2f
1:
    orr x1, x1, #0x1000000000000
    cmp x1, x2
    b.ne .Ltask_bad_root
2:
    // Executable frames were cleaned and invalidated by publish_code
    // at their last W-to-X transition. A syscall does not modify code.
    isb
    ldr x2, [x0, #{pc}]
    msr elr_el1, x2
    ldr x2, [x0, #{tls}]
    msr tpidr_el0, x2
    ldr x2, [x0, #248]
    msr sp_el0, x2
    // EL0t, IRQ enabled. Only the four condition bits come from the task.
    ldr x2, [x0, #{flags}]
    and x2, x2, #0xf0000000
    mov x3, #0x340
    orr x2, x2, x3
    msr spsr_el1, x2
    ldr w2, [x0, #{fpcr}]
    msr fpcr, x2
    ldr w2, [x0, #{fpsr}]
    msr fpsr, x2
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    ldr q\n, [x0, #{fp}+16*\n]
    .endr
    adr x2, .Ltask_vectors
    msr vbar_el1, x2
    isb
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,0
    ldr x\n, [x0, #8*\n]
    .endr
    eret

.Ltask_irq:
    stp x0, x1, [sp, #112]
    mov x1, #-1
    b .Ltask_save
.Ltask_sync:
    stp x0, x1, [sp, #112]
    mrs x1, esr_el1
.Ltask_save:
    ldr x0, [sp, #104]
    .irp n, 2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    str x\n, [x0, #8*\n]
    .endr
    ldp x2, x3, [sp, #112]
    stp x2, x3, [x0]
    mrs x2, sp_el0
    str x2, [x0, #248]
    mrs x2, elr_el1
    str x2, [x0, #{pc}]
    mrs x2, tpidr_el0
    str x2, [x0, #{tls}]
    mrs x2, spsr_el1
    and x2, x2, #0xf0000000
    str x2, [x0, #{flags}]
    mrs x2, fpcr
    str w2, [x0, #{fpcr}]
    mrs x2, fpsr
    str w2, [x0, #{fpsr}]
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    str q\n, [x0, #{fp}+16*\n]
    .endr
    mov x0, x1
    mrs x1, far_el1
    clrex
    .irp n, 8,9,10,11,12,13,14,15
    ldr d\n, [sp, #192+8*(\n-8)]
    .endr
    ldp x2, x3, [sp, #176]
    msr fpcr, x2
    msr fpsr, x3
    ldp x2, x3, [sp, #144]
    msr sp_el0, x2
    msr tpidr_el0, x3
    ldp x2, x3, [sp, #128]
    dsb ish
    // A saved ASID of 1 means PAN automatically blocked EL1 data access.
    tbz x2, #48, 2f
    mrs x2, pan
    tbz x2, #22, .Ltask_bad_root
    b 3f
2:
    msr ttbr0_el1, x2
    isb
    tlbi aside1, xzr
    dsb ish
    isb
3:
    msr vbar_el1, x3
    isb
    ldp x2, x3, [sp, #160]
    msr cpacr_el1, x2
    msr daif, x3
    isb
    .irp n, 18,19,20,21,22,23,24,25,26,27,28,29,30
    ldr x\n, [sp, #8*(\n-18)]
    .endr
    add sp, sp, #256
    ret

.Ltask_bad_root:
    b glenda_aarch64_vectors_vector
