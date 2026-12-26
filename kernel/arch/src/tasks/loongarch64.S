.text
.globl glenda_task_run
.hidden glenda_task_run
glenda_task_run:
    csrrd $t0, 0x19
    bne $t0, $a1, .Lbad_root
    addi.d $sp, $sp, -160
    st.d $a0, $sp, 0
    st.d $ra, $sp, 8
    st.d $tp, $sp, 16
    .irp n,21,22,23,24,25,26,27,28,29,30,31
    st.d $r\n, $sp, 24+8*(\n-21)
    .endr
    csrrd $t0, 0xc
    csrrd $t1, 0x30
    st.d $t0, $sp, 112
    st.d $t1, $sp, 120
    ld.d $t1, $a0, {lasx}
    # Profile 2 is scalar FP only. Never grant LSX or LASX to it.
    li.w $t0, 2
    bne $t1, $t0, .Lvector_euen
    li.w $t0, 1
    b .Lapply_euen
.Lvector_euen:
    slli.d $t0, $t1, 2
    ori $t0, $t0, 3
.Lapply_euen:
    csrwr $t0, 2
    ld.w $t0, $a0, {fcsr}
    movgr2fcsr $fcsr0, $t0
    .irp n,0,1,2,3,4,5,6,7
    ld.bu $t0, $a0, {fcc}+\n
    movgr2cf $fcc\n, $t0
    .endr
    ld.d $t1, $a0, {lasx}
    beqz $t1, .Llsx_ld
    li.w $t0, 2
    beq $t1, $t0, .Lscalar_ld
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    xvld $xr\n, $a0, {fp}+32*\n
    .endr
    b .Ldone_ld
.Llsx_ld:
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    vld $vr\n, $a0, {fp}+32*\n
    .endr
    b .Ldone_ld
.Lscalar_ld:
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    fld.d $f\n, $a0, {fp}+32*\n
    .endr
.Ldone_ld:
    ld.d $t0, $a0, {pc}
    csrwr $t0, 6
    li.w $t0, 7
    csrwr $t0, 1
    move $t0, $sp
    csrwr $t0, 0x30
    la.local $t0, .Ltask_trap
    csrwr $t0, 0xc
    .irp n,1,2,3,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,4
    ld.d $r\n, $a0, 8*\n
    .endr
    ertn
.Lbad_root:
    li.w $a0, -1
    move $a1, $zero
    jr $ra

.balign 4096
.Ltask_trap:
    csrwr $sp, 0x30
    st.d $a0, $sp, 128
    ld.d $a0, $sp, 0
    .irp n,0,1,2,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    st.d $r\n, $a0, 8*\n
    .endr
    csrrd $t0, 0x30
    st.d $t0, $a0, 24
    ld.d $t0, $sp, 128
    st.d $t0, $a0, 32
    csrrd $t0, 6
    st.d $t0, $a0, {pc}
    movfcsr2gr $t0, $fcsr0
    st.w $t0, $a0, {fcsr}
    .irp n,0,1,2,3,4,5,6,7
    movcf2gr $t0, $fcc\n
    st.b $t0, $a0, {fcc}+\n
    .endr
    ld.d $t1, $a0, {lasx}
    beqz $t1, .Llsx_st
    li.w $t0, 2
    beq $t1, $t0, .Lscalar_st
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    xvst $xr\n, $a0, {fp}+32*\n
    .endr
    b .Ldone_st
.Llsx_st:
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    vst $vr\n, $a0, {fp}+32*\n
    .endr
    b .Ldone_st
.Lscalar_st:
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    fst.d $f\n, $a0, {fp}+32*\n
    .endr
.Ldone_st:
    csrwr $zero, 2
    csrrd $a0, 5
    bstrpick.d $a0, $a0, 21, 16
    csrrd $a1, 7
    ld.d $t0, $sp, 112
    ld.d $t1, $sp, 120
    csrwr $t0, 0xc
    csrwr $t1, 0x30
    ld.d $ra, $sp, 8
    ld.d $tp, $sp, 16
    .irp n,21,22,23,24,25,26,27,28,29,30,31
    ld.d $r\n, $sp, 24+8*(\n-21)
    .endr
    addi.d $sp, $sp, 160
    jr $ra
