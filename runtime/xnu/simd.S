// The port is compiled with -mgeneral-regs-only. These two audited leaves
// are its sole access to the 520-byte ARM_NEON_SAVED_STATE64 payload.
.text
.arch_extension fp
.arch_extension simd
.macro bank op
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    \op q\n, [x0, #16*\n]
.endr
.endm

.global khi_neon_save
.type khi_neon_save,%function
khi_neon_save:
    bank str
    mrs x1, fpsr
    str w1, [x0, #512]
    mrs x1, fpcr
    str w1, [x0, #516]
    ret
.size khi_neon_save, .-khi_neon_save

.global khi_neon_load
.type khi_neon_load,%function
khi_neon_load:
    bank ldr
    ldr w1, [x0, #512]
    msr fpsr, x1
    ldr w1, [x0, #516]
    msr fpcr, x1
    ret
.size khi_neon_load, .-khi_neon_load
