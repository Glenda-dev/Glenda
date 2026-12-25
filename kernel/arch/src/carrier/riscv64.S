.text
.balign 4
.global glenda_native_enter
glenda_native_enter:
    addi sp, sp, -128
    sd ra, 0(sp)
    sd gp, 8(sp)
    sd tp, 16(sp)
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11
    sd s\n, 24+8*\n(sp)
    .endr
    lla t0, glenda_native_saved_sp
    sd sp, 0(t0)
    bnez a3, glenda_native_resume
    mv sp, a0
    mv tp, a1
    ld a0, 0(a2)
    ld a1, 8(a2)
    ld a3, 24(a2)
    ld a2, 16(a2)
    .irp n,1,3,5,6,7,8,9,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    li x\n, 0
    .endr
    j glenda_native_start

.global glenda_native_start
glenda_native_start:
    mv a4, sp
    tail glenda_native_body

.global glenda_native_leave
glenda_native_leave:
    lla t0, glenda_native_saved_sp
    ld sp, 0(t0)
    sd zero, 0(t0)
    ld ra, 0(sp)
    ld gp, 8(sp)
    ld tp, 16(sp)
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11
    ld s\n, 24+8*\n(sp)
    .endr
    addi sp, sp, 128
    ret

.global glenda_native_pause
glenda_native_pause:
    addi sp, sp, -128
    sd ra, 0(sp)
    sd gp, 8(sp)
    sd tp, 16(sp)
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11
    sd s\n, 24+8*\n(sp)
    .endr
    sd sp, 0(a0)
    j glenda_native_leave

glenda_native_resume:
    mv sp, a3
    ld ra, 0(sp)
    ld gp, 8(sp)
    ld tp, 16(sp)
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11
    ld s\n, 24+8*\n(sp)
    .endr
    addi sp, sp, 128
    ret
