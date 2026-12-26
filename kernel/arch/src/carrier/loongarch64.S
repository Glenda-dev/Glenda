.text
.macro push_host
    addi.d $sp, $sp, -128
    st.d $ra, $sp, 0
    st.d $tp, $sp, 8
    .irp n,21,22,23,24,25,26,27,28,29,30,31
    st.d $r\n, $sp, 16+8*(\n-21)
    .endr
.endm
.macro pop_host
    ld.d $ra, $sp, 0
    ld.d $tp, $sp, 8
    .irp n,21,22,23,24,25,26,27,28,29,30,31
    ld.d $r\n, $sp, 16+8*(\n-21)
    .endr
    addi.d $sp, $sp, 128
    jr $ra
.endm
.global glenda_native_enter
glenda_native_enter:
    push_host
    la.local $t0, glenda_native_saved_sp
    st.d $sp, $t0, 0
    bnez $a3, .Lnative_resume
    move $sp, $a0
    move $tp, $a1
    ld.d $a0, $a2, 0
    ld.d $a1, $a2, 8
    ld.d $a3, $a2, 24
    ld.d $a2, $a2, 16
    .irp n,1,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    move $r\n, $zero
    .endr

.global glenda_native_start
glenda_native_start:
    move $a4, $sp
    b glenda_native_body

.global glenda_native_leave
glenda_native_leave:
    la.local $t0, glenda_native_saved_sp
    ld.d $sp, $t0, 0
    st.d $zero, $t0, 0
    pop_host

.global glenda_native_pause
glenda_native_pause:
    push_host
    st.d $sp, $a0, 0
    b glenda_native_leave
.Lnative_resume:
    move $sp, $a3
    pop_host
