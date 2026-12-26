// Noncooperative interval while B owns its logical stack. x15 is an
// observation tag only. No direct entry or privileged state is needed.
.text
.p2align 4
.global khi_busy
.type khi_busy,%function
khi_busy:
    stp x19, x20, [sp, #-32]!
    str x0, [sp, #16]
    mov x19, #0x400000
    mov x20, #0x3141
    mov x15, #0x4250
    movk x15, #0x4b48, lsl #16
1:
    add x20, x20, #3
    subs x19, x19, #1
    b.ne 1b
    mov x15, xzr
    ldr x1, [sp, #16]
    cmp x1, x0
    csel x0, x20, xzr, eq
    ldp x19, x20, [sp], #32
    ret
.size khi_busy, .-khi_busy
