// LSX registers overlap the scalar FPRs. Preserve all 128 bits per lane.
.macro registers op, base
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    \op $vr\n, \base, (16*\n)
.endr
.endm

.macro save base
    registers vst, \base
    movfcsr2gr $t0, $fcsr0
    st.w $t0, \base, 512
.endm

.macro restore base
    registers vld, \base
    ld.w $t0, \base, 512
    movgr2fcsr $fcsr0, $t0
.endm

.text
.global exercise
.type exercise,@function
exercise:
    addi.d $sp, $sp, -528
    save $sp
    move $t1, $a1
    restore $a0
    bnez $a2, 1f
    li.w $a7, 124 // sched_yield
    syscall 0
    b 3f
1:
    la.local $t2, caught
    move $a0, $zero
    li.d $t3, 0x80000000
2:
    addi.d $a0, $a0, 1
    ld.w $t0, $t2, 0
    bnez $t0, 3f
    bltu $a0, $t3, 2b
3:
    save $t1
    restore $sp
    addi.d $sp, $sp, 528
    jr $ra

.global overwrite
.type overwrite,@function
overwrite:
    la.local $t1, poison
    restore $t1
    la.local $t1, caught
    st.w $a0, $t1, 0
    jr $ra
