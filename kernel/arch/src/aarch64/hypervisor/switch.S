// VHE, non-secure EL2h. The host SP and return address are never visible
// at EL1. No Rust code runs with guest translations or guest FP live.
.arch armv8.2-a
.section .text
.balign 2048
.Lguest_vectors:
.rept 8
    b .Lhost_fault
    .balign 128
.endr
    b .Lsync
    .balign 128
    b .Lirq
    .balign 128
.rept 6
    b .Lfatal
    .balign 128
.endr
.Lhost_fault:
    // Synchronous host errors during the transition cannot be attributed
    // to a guest. Restore the original host vector and route to its fault.
    ldr x9, [sp, #112]
    msr vbar_el2, x9
    isb
    add x9, x9, #512
    br x9

.macro vectors op, base
    \op q0, q1, [\base, #0]
    \op q2, q3, [\base, #32]
    \op q4, q5, [\base, #64]
    \op q6, q7, [\base, #96]
    \op q8, q9, [\base, #128]
    \op q10, q11, [\base, #160]
    \op q12, q13, [\base, #192]
    \op q14, q15, [\base, #224]
    \op q16, q17, [\base, #256]
    \op q18, q19, [\base, #288]
    \op q20, q21, [\base, #320]
    \op q22, q23, [\base, #352]
    \op q24, q25, [\base, #384]
    \op q26, q27, [\base, #416]
    \op q28, q29, [\base, #448]
    \op q30, q31, [\base, #480]
.endm

.balign 16
.global glenda_vm1_enter
.hidden glenda_vm1_enter
glenda_vm1_enter:
    sub sp, sp, #688
    stp x19, x20, [sp, #0]
    stp x21, x22, [sp, #16]
    stp x23, x24, [sp, #32]
    stp x25, x26, [sp, #48]
    stp x27, x28, [sp, #64]
    stp x29, x30, [sp, #80]
    mrs x9, hcr_el2
    stp x0, x9, [sp, #96]
    mrs x9, vbar_el2
    mrs x10, sp_el0
    stp x9, x10, [sp, #112]
    mrs x9, tpidr_el0
    mrs x10, tpidrro_el0
    stp x9, x10, [sp, #128]
    mrs x9, fpcr
    mrs x10, fpsr
    stp x9, x10, [sp, #144]
    add x9, sp, #176
    vectors stp, x9
    add x9, x0, #352
    vectors ldp, x9
    ldp x9, x10, [x0, #320]
    msr fpcr, x9
    msr fpsr, x10
    ldp x9, x10, [x0, #304]
    msr tpidr_el0, x9
    msr tpidrro_el0, x10
    ldr x9, [x0, #296]
    msr sp_el0, x9
    ldp x9, x10, [x0, #248]
    msr elr_el2, x9
    msr spsr_el2, x10
    adr x9, .Lguest_vectors
    msr vbar_el2, x9
    dsb ish
    msr hcr_el2, x1
    isb
    ldp x2,x3,[x0,#16]
    ldp x4,x5,[x0,#32]
    ldp x6,x7,[x0,#48]
    ldp x8,x9,[x0,#64]
    ldp x10,x11,[x0,#80]
    ldp x12,x13,[x0,#96]
    ldp x14,x15,[x0,#112]
    ldp x16,x17,[x0,#128]
    ldp x18,x19,[x0,#144]
    ldp x20,x21,[x0,#160]
    ldp x22,x23,[x0,#176]
    ldp x24,x25,[x0,#192]
    ldp x26,x27,[x0,#208]
    ldp x28,x29,[x0,#224]
    ldr x30,[x0,#240]
    ldp x0,x1,[x0]
    eret
.Lsync:
    stp x0,x1,[sp,#160]
    mov x1,#0
    b .Lexit
.Lirq:
    stp x0,x1,[sp,#160]
    mov x1,#1
    b .Lexit
.Lfatal:
    stp x0,x1,[sp,#160]
    mov x1,#2
.Lexit:
    ldr x0,[sp,#96]
    str x1,[x0,#288]
    stp x2,x3,[x0,#16]
    stp x4,x5,[x0,#32]
    stp x6,x7,[x0,#48]
    stp x8,x9,[x0,#64]
    stp x10,x11,[x0,#80]
    stp x12,x13,[x0,#96]
    stp x14,x15,[x0,#112]
    stp x16,x17,[x0,#128]
    stp x18,x19,[x0,#144]
    stp x20,x21,[x0,#160]
    stp x22,x23,[x0,#176]
    stp x24,x25,[x0,#192]
    stp x26,x27,[x0,#208]
    stp x28,x29,[x0,#224]
    str x30,[x0,#240]
    ldp x9,x10,[sp,#160]
    stp x9,x10,[x0]
    mrs x9,elr_el2
    mrs x10,spsr_el2
    stp x9,x10,[x0,#248]
    mrs x9,esr_el2
    mrs x10,far_el2
    stp x9,x10,[x0,#264]
    mrs x9,hpfar_el2
    str x9,[x0,#280]
    mrs x9,sp_el0
    str x9,[x0,#296]
    mrs x9,tpidr_el0
    mrs x10,tpidrro_el0
    stp x9,x10,[x0,#304]
    mrs x9,fpcr
    mrs x10,fpsr
    stp x9,x10,[x0,#320]
    add x9,x0,#352
    vectors stp,x9
    dsb ish
    ldr x9,[sp,#104]
    msr hcr_el2,x9
    isb
    ldp x9,x10,[sp,#112]
    msr vbar_el2,x9
    msr sp_el0,x10
    ldp x9,x10,[sp,#128]
    msr tpidr_el0,x9
    msr tpidrro_el0,x10
    ldp x9,x10,[sp,#144]
    msr fpcr,x9
    msr fpsr,x10
    add x9,sp,#176
    vectors ldp,x9
    ldp x19, x20, [sp, #0]
    ldp x21, x22, [sp, #16]
    ldp x23, x24, [sp, #32]
    ldp x25, x26, [sp, #48]
    ldp x27, x28, [sp, #64]
    ldp x29, x30, [sp, #80]
    add sp, sp, #688
    isb
    ret
