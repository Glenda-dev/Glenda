// A state consists of q0..q31, FPSR, FPCR. x9 is scratch.
.macro vectors op, base
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    \op q\n, [\base, #(16*\n)]
.endr
.endm

.macro save base
    vectors str, \base
    mrs x9, fpsr
    str w9, [\base, #512]
    mrs x9, fpcr
    str w9, [\base, #516]
.endm

.macro restore base
    vectors ldr, \base
    ldr w9, [\base, #512]
    msr fpsr, x9
    ldr w9, [\base, #516]
    msr fpcr, x9
.endm

.text
.global exercise
.type exercise,%function
exercise:
    sub sp, sp, #528
    save sp
    mov x10, x1
    restore x0
    cbnz w2, 1f
    mov x8, #124 // sched_yield
    svc #0
    b 3f
1:
    adrp x11, caught
    add x11, x11, :lo12:caught
    mov x0, #0
2:
    add x0, x0, #1
    ldr w9, [x11]
    cbnz w9, 3f
    tbnz x0, #31, 3f
    b 2b
3:
    save x10
    restore sp
    add sp, sp, #528
    ret

// The kernel must undo this deliberate clobber at rt_sigreturn.
.global overwrite
.type overwrite,%function
overwrite:
    adrp x10, poison
    add x10, x10, :lo12:poison
    restore x10
    adrp x10, caught
    str w0, [x10, :lo12:caught]
    ret
