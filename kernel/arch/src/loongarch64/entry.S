.section .text.boot,"ax"
.globl _start
_start:
    la.local $t0, glenda_fault_vector
    csrwr $t0, 0xc
    move $a4, $sp
    b glenda_boot

.section .text.first,"ax"
.globl glenda_first
glenda_first:
    b glenda_first_main

.section .text.secondary,"ax"
.globl glenda_secondary
.globl glenda_secondary_high
glenda_secondary:
    # Firmware jumps to a physical address. Switch to DA before changing
    # DMWs and do not touch the firmware stack or any shared globals.
    li.w $t0, 8
    csrwr $t0, 0
    csrwr $zero, 4
    csrwr $zero, 0x41
    csrwr $zero, 0x180
    csrwr $zero, 0x181
    csrwr $zero, 0x182
    csrwr $zero, 0x183
    la.local $t0, GLENDA_LA_MAIL
    ld.d $t1, $t0, 0
    li.w $t0, 0x1020
    iocsrwr.d $zero, $t0
    li.w $t0, 0x100c
    li.w $t2, 1
    iocsrwr.w $t2, $t0
    dbar 0
    ld.d $t0, $t1, 0
    csrwr $t0, 0x19
    ld.d $t0, $t1, 8
    csrwr $t0, 0x1a
    ld.d $t2, $t1, 16
    ld.d $sp, $t1, 24
    ld.d $a0, $t1, 32
    ld.d $t3, $t1, 40
    csrrd $a1, 0x20
    andi $a1, $a1, 2047
    li.w $t0, {pwcl}
    csrwr $t0, 0x1c
    li.w $t0, {pwch}
    csrwr $t0, 0x1d
    li.w $t0, 12
    csrwr $t0, 0x1e
    li.w $t0, 12
    csrwr $t0, 0x8e
    la.local $t0, glenda_refill
    csrwr $t0, 0x88
    csrwr $zero, 0x18
    invtlb 0, $zero, $zero
    dbar 0
    li.w $t0, 0xb0
    csrwr $t0, 0
    ibar 0
    jr $t2
glenda_secondary_high:
    csrwr $t3, 0x19
    invtlb 0, $zero, $zero
    ibar 0
    la.local $t0, glenda_fault_vector
    csrwr $t0, 0xc
    move $ra, $zero
    move $tp, $zero
    b glenda_secondary_main

.text
.balign 4096
.globl glenda_refill
.hidden glenda_refill
glenda_refill:
    # Refill runs in direct-address mode. Save both scratch registers
    # without using the interrupted stack. KS0 belongs to trap entry.
    csrwr $t0, 0x8b
    csrwr $t1, 0x31
    csrrd $t0, 0x1b
    lddir $t0, $t0, 3
    beqz $t0, .Lmissing
    lddir $t0, $t0, 2
    beqz $t0, .Lmissing
    # LDDIR can mask the directory value to PALEN. Load the full word at
    # VA[29:21] to preserve NX on a 2 MiB leaf. LDPTE handles either size.
    csrrd $t1, 0x89
    bstrpick.d $t1, $t1, 29, 21
    alsl.d $t0, $t1, $t0, 3
    ld.d $t0, $t0, 0
    sltui $t1, $t0, 3
    bnez $t1, .Lmissing  # zero or RESERVED
    ldpte $t0, 0
    ldpte $t0, 1
    b .Lfill
.Lmissing:
    # An invalid pair must never inherit the preceding huge-page size.
    li.w $t0, 12
    li.w $t1, 63
    csrxchg $t0, $t1, 0x8e
    csrwr $zero, 0x8c
    csrwr $zero, 0x8d
.Lfill:
    tlbfill
    csrrd $t1, 0x31
    csrrd $t0, 0x8b
    ertn

.balign 4096
.globl glenda_fault_vector
.hidden glenda_fault_vector
glenda_fault_vector:
    csrrd $a0, 5
    csrrd $a1, 6
    csrrd $a2, 7
    b glenda_fault

.globl glenda_invoke
glenda_invoke:
    addi.d $sp, $sp, -144
    st.d $ra, $sp, 24
    .irp n,7,8,9,10,11,12,13,14,15,16,17,18,19,20
    st.d $r\n, $sp, (\n-3)*8
    .endr
    move $a6, $a7
    move $a7, $sp
    bl glenda_dispatch
    ld.d $a0, $sp, 0
    ld.d $a1, $sp, 8
    ld.d $a2, $sp, 16
    ld.d $ra, $sp, 24
    .irp n,7,8,9,10,11,12,13,14,15,16,17,18,19,20
    ld.d $r\n, $sp, (\n-3)*8
    .endr
    addi.d $sp, $sp, 144
    jr $ra

.globl glenda_leaf_call
glenda_leaf_call:
    addi.d $sp, $sp, -32
    st.d $ra, $sp, 0
    st.d $s0, $sp, 8
    st.d $tp, $sp, 16
    move $s0, $sp
    move $t0, $a0
    move $sp, $a1
    move $a0, $a2
    move $a1, $a3
    jirl $ra, $t0, 0
    move $sp, $s0
    ld.d $tp, $sp, 16
    ld.d $s0, $sp, 8
    ld.d $ra, $sp, 0
    addi.d $sp, $sp, 32
    jr $ra

.balign 4096
# Secondary test interrupts never touch the global BSP budget. The
# interrupted code is PLV0. KS2/KS3 save the scratch registers while
# KS4 records the single confirmed timer delivery on this CPU.
.globl glenda_ap_timer_vector
.hidden glenda_ap_timer_vector
glenda_ap_timer_vector:
    csrwr $t0, 0x32
    csrwr $t1, 0x33
    csrrd $t0, 5
    srli.d $t1, $t0, 16
    bnez $t1, glenda_fault_vector
    andi $t1, $t0, 2048
    beqz $t1, glenda_fault_vector
    csrwr $zero, 0x41
    li.w $t0, 1
    csrwr $t0, 0x44
    li.w $t0, 4
    csrxchg $zero, $t0, 1
    li.w $t0, 1
    csrwr $t0, 0x34
    csrrd $t1, 0x33
    csrrd $t0, 0x32
    ertn

.balign 4096
.globl glenda_budget_vector
.hidden glenda_budget_vector
glenda_budget_vector:
    addi.d $sp, $sp, -208
    .irp n,1,2,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21
    st.d $r\n, $sp, 8*\n
    .endr
    csrrd $t0, 5
    srli.d $t1, $t0, 16
    bnez $t1, glenda_fault_vector
    andi $t1, $t0, 2048
    beqz $t1, glenda_fault_vector
    csrrd $t0, 6
    csrrd $t1, 1
    st.d $t0, $sp, 176
    st.d $t1, $sp, 184
    bl glenda_budget_irq
    ld.d $t0, $sp, 176
    ld.d $t1, $sp, 184
    csrwr $t0, 6
    csrwr $t1, 1
    la.local $t0, glenda_budget_vector
    csrwr $t0, 0xc
    .irp n,1,2,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21
    ld.d $r\n, $sp, 8*\n
    .endr
    addi.d $sp, $sp, 208
    ertn

.globl glenda_enter_user
glenda_enter_user:
    csrwr $a0, 6
    move $sp, $a1
    csrwr $a2, 0x30
    la.local $t0, .Luser_trap
    csrwr $t0, 0xc
    li.w $t0, 7
    csrwr $t0, 1
    csrwr $zero, 2
    move $a0, $a3
    move $a1, $a4
    move $a2, $a5
    move $a3, $a6
    .irp n,1,2,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    move $r\n, $zero
    .endr
    ertn

.balign 4096
.Luser_trap:
    csrwr $sp, 0x30
    addi.d $sp, $sp, -256
    .irp n,0,1,2,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    st.d $r\n, $sp, 8*\n
    .endr
    csrrd $t0, 0x30
    st.d $t0, $sp, 24
    la.local $t0, glenda_fault_vector
    csrwr $t0, 0xc
    move $a0, $sp
    csrrd $a1, 5
    bstrpick.d $a1, $a1, 21, 16
    csrrd $a2, 6
    bl glenda_user_dispatch
    csrwr $a0, 6
    li.w $t0, 7
    csrwr $t0, 1
    la.local $t0, .Luser_trap
    csrwr $t0, 0xc
    ld.d $t0, $sp, 24
    csrwr $t0, 0x30
    .irp n,1,2,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    ld.d $r\n, $sp, 8*\n
    .endr
    addi.d $sp, $sp, 256
    csrwr $sp, 0x30
    ertn
