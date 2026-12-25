// A state consists of f0..f31 and FCSR. t0 is scratch.
.macro registers op, base
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    \op f\n, (8*\n)(\base)
.endr
.endm

.macro save base
    registers fsd, \base
    frcsr t0
    sw t0, 256(\base)
.endm

.macro restore base
    registers fld, \base
    lw t0, 256(\base)
    fscsr t0
.endm

.text
.global exercise
.type exercise,@function
exercise:
    addi sp, sp, -272
    save sp
    mv t1, a1
    restore a0
    bnez a2, 1f
    li a7, 124 // sched_yield
    ecall
    j 3f
1:
    lla t2, caught
    li a0, 0
    li t3, 0x80000000
2:
    addi a0, a0, 1
    lw t0, 0(t2)
    bnez t0, 3f
    bltu a0, t3, 2b
3:
    save t1
    restore sp
    addi sp, sp, 272
    ret

.global overwrite
.type overwrite,@function
overwrite:
    lla t1, poison
    restore t1
    lla t1, caught
    sw a0, 0(t1)
    ret
