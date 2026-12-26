.section .text.user_fixture,"ax"
.balign 4096
.globl glenda_user_fixture
glenda_user_fixture:
    move $s3, $a3
    ld.d $s1, $s3, 264
    li.d $s2, 0x474c0001
    li.d $s0, 0x42
    bne $a0, $s0, .Luser_fail
    ld.d $t0, $a3, 296
    bnez $t0, .Luser_fail
    ld.d $t0, $a3, 328
    bnez $t0, .Luser_fail
    ld.d $t0, $a3, 376
    bnez $t0, .Luser_fail
    li.d $tp, 0x22

    move $a7, $s2
    li.d $a1, 1
    li.d $a3, 0
    syscall 0
    .globl glenda_user_query_return
glenda_user_query_return:
    bnez $a0, .Luser_fail
    li.d $t0, 2
    bne $a1, $t0, .Luser_fail
    li.d $t0, 1
    bne $a2, $t0, .Luser_fail
    li.d $t0, {timer_page}
    li.d $t1, 0x1000000
.Lwait_timer:
    ld.d $t2, $t0, 0
    bnez $t2, .Lresume
    addi.d $t1, $t1, -1
    bnez $t1, .Lwait_timer
    b .Luser_fail
.Lresume:
    dbar 0
    bne $t2, $a2, .Luser_fail
    li.d $t0, {rx_page}
    .globl glenda_user_write_rx
glenda_user_write_rx:
    st.d $zero, $t0, 0
    li.d $t0, {kernel}
    .globl glenda_user_read_kernel
glenda_user_read_kernel:
    ld.d $t1, $t0, 0
    li.d $t0, 0x22
    bne $tp, $t0, .Luser_fail
    .macro reject num, method, handle, error
    li.d $a7, \num
    li.d $a0, \handle
    li.d $a1, \method
    li.d $a2, 0
    syscall 0
    li.d $t0, \error
    bne $a0, $t0, .Luser_fail
    bnez $a1, .Luser_fail
    bnez $a2, .Luser_fail
    .endm
    reject 0, 1, 0x42, -1
    reject 0x474c0001, 255, 0x42, -2
    reject 0x474c0001, 1, 5, -3
    reject 0x474c0001, 0x101, 0x42, -4
    reject 0x474c0001, 0x203, 0x42, -5
    li.d $a0, 0x42
    li.d $a1, 4
    syscall 0
    bnez $a0, .Luser_fail
    bnez $a1, .Luser_fail
    bnez $a2, .Luser_fail
    reject 0x474c0001, 1, 0x42, -3

    // Both callers use private windows. Keep RX and self across context switches.
    .macro expect_reg reg, val
    li.d $t1, \val
    bne \reg, $t1, .Luser_fail
    .endm
    .macro expect_word base, off, val
    ld.d $t0, \base, \off
    expect_reg $t0, \val
    .endm
    .macro ipc_call handle, method, p0, p1, p2, status, out0, out1, p3=0
    move $a0, \handle
    li.d $a1, \method
    move $a2, \p0
    li.d $a3, \p1
    li.d $a4, \p2
    li.d $a5, \p3
    move $a7, $s2
    syscall 0
    expect_reg $a0, \status
    expect_reg $a1, \out0
    expect_reg $a2, \out1
    .endm
    .macro submit_one cookie, first, head, status, value
    // Fresh SQ slots start zeroed. Write only the live fields.
    li.d $t0, 0x46
    st.d $t0, $s4, 0
    li.d $t0, \cookie
    st.d $t0, $s4, 8
    li.d $t0, 3
    st.w $t0, $s4, 40
    li.d $t0, 2
    st.h $t0, $s4, 44
    li.d $t0, 0x6261
    st.h $t0, $s4, 64
    dbar 0
    li.d $t0, 1
    ipc_call $s1, 0x510, $t0, \first, 1, 0, 1, \head
    expect_reg $tp, 0x22
    expect_word $s3, 64, \head
    .if \first
    li.d $t0, 1
    ipc_call $s1, 0x512, $t0, \cookie, 0, 0, 0, 0
    .endif
    expect_word $s3, 128, \head
    dbar 0
    expect_word $s5, 0, \cookie
    expect_word $s5, 8, \status
    expect_word $s5, 16, 0
    expect_word $s5, 24, \value
    expect_word $s5, 32, \head
    expect_word $s5, 40, 0
    expect_word $s5, 48, 1
    .endm
    .macro ack_to head
    dbar 0
    li.d $t0, 1
    ipc_call $s1, 0x511, $t0, \head, 0, 0, \head, \head
    expect_word $s3, 72, \head
    .endm

    ld.d $s4, $s3, 40
    li.d $t0, 2048
    add.d $s4, $s4, $t0
    add.d $s5, $s3, $t0
    submit_one 17, 0, 1, 0, 2
    ld.d $s6, $s3, 56
    ipc_call $s6, 0x702, $zero, 0, 0, 0, 1, 2
    li.d $t0, 2
    ipc_call $s6, 0x703, $t0, 1, 0, 0, 1, 2
    li.d $t0, 2
    ipc_call $s6, 0x703, $t0, 1, 0, -11, 0, 0
    ack_to 1

    ld.d $t0, $s3, 32
    andi $t0, $t0, 256
    beqz $t0, .Lqueued
    li.d $s7, 0x46
    li.d $s8, 7
    ipc_call $s7, 0x60f, $s8, 11, 22, 0, 0, 66, 33
    expect_word $s3, 192, 2
    ipc_call $s7, 0x60f, $s8, 11, 22, -16, 3, 2, 33
    ipc_call $s7, 0x60f, $s8, 11, 22, -10, 0, 0, 33
    li.d $fp, 1
    ipc_call $s1, 0x517, $fp, 3, 0, -11, 0, 0
    ipc_call $s1, 0x517, $fp, 3, 1, -12, 0, 0
    ipc_call $s1, 0x518, $fp, 3, 0, 0, 0, 0
    ipc_call $s1, 0x517, $fp, 3, -1, 0, 0, 66
    ipc_call $s1, 0x517, $fp, 3, 0, -6, 0, 0
    ipc_call $s6, 0x702, $zero, 0, 0, 0, 1, 3
    expect_reg $tp, 0x22
    expect_word $s3, 64, 1
    expect_word $s3, 72, 1
    expect_word $s3, 128, 1
    expect_word $s3, 192, 3
    li.d $s7, 0x49
    li.d $s8, 3
    ipc_call $s7, 0x60d, $s8, 10, 20, 0, 0, 30, 41
    expect_word $s3, 192, 3
    ipc_call $s7, 0x60d, $s8, 10, 20, -16, 41, 1, 41
    ipc_call $s7, 0x60f, $s8, 11, 22, -10, 0, 0, 33
    ipc_call $s1, 0x517, $fp, 41, 0, -6, 0, 0
    ipc_call $s1, 0x515, $fp, 41, 0, -11, 0, 0
    ipc_call $s1, 0x515, $fp, 41, 1, -12, 0, 0
    ipc_call $s1, 0x516, $fp, 41, 0, 0, 0, 0
    ipc_call $s1, 0x515, $fp, 41, -1, 0, 0, 30
    ipc_call $s1, 0x515, $fp, 41, 0, -6, 0, 0
    ipc_call $s6, 0x702, $zero, 0, 0, 0, 1, 4
    expect_word $s3, 64, 1
    expect_word $s3, 72, 1
    expect_word $s3, 128, 1
    expect_word $s3, 192, 4
    .if {rounds}
    .macro send_bench op, extra, count
    li.d $fp, \count
8:
    ipc_call $s7, \op, $s8, 10, 20, 0, 0, 30, \extra
    addi.d $fp, $fp, -1
    bnez $fp, 8b
    .endm
    send_bench 0x60d, 41, {rounds}
    send_bench 0x60f, 0, 2*{rounds}
    send_bench 0x60d, 41, {rounds}
    expect_word $s3, 64, 1
    expect_word $s3, 72, 1
    expect_word $s3, 128, 1
    expect_word $s3, 192, 4
    .endif
.Lqueued:
    // Leave this message queued for cancellation.
    addi.d $s4, $s4, 128
    addi.d $s5, $s5, 128
    submit_one 18, 1, 2, -13, 0
    ack_to 2
    b .Luser_ok

.balign 4
.globl glenda_receiver_fixture
glenda_receiver_fixture:
    move $s3, $a3
    ld.d $s1, $s3, 264
    li.d $s2, 0x474c0001
    expect_reg $a0, 0x47
    move $s4, $a0
    expect_reg $tp, 0
    expect_word $s3, 312, 3
    li.d $t0, 1
    ipc_call $s4, 0x601, $t0, 0, 0, 0, 1, 0
    // RX.Control has a 32-byte header before the Receive record.
    addi.d $s3, $s3, 1056
    ld.d $s5, $s3, 0
    beqz $s5, .Luser_fail
    expect_word $s3, 8, 0
    expect_word $s3, 24, 2
    expect_word $s3, 32, 3
    expect_word $s3, 40, 2
    expect_word $s3, 48, 1
    expect_word $s3, 64, 0x6261
    li.d $tp, 0x33
    ipc_call $s4, 0x602, $s5, 0, 2, 0, 0, 0
    ipc_call $s4, 0x602, $s5, 0, 2, -6, 0, 0
    ld.d $t0, $s3, -1024
    andi $t0, $t0, 256
    beqz $t0, .Luser_ok
    li.d $s6, -1
    .macro receive_call id
    ipc_call $s4, 0x615, $s6, 0, 0, 0, \id, 7
    dbar 0
    expect_reg $tp, 0x33
    ld.w $t0, $s3, -24
    expect_reg $t0, 0x615
    ld.hu $t0, $s3, -20
    expect_reg $t0, 128
    ld.hu $t0, $s3, -18
    expect_reg $t0, 1
    expect_word $s3, 0, \id
    expect_word $s3, 8, 0
    expect_word $s3, 16, 2
    expect_word $s3, 24, 1
    expect_word $s3, 32, 0x1001
    expect_word $s3, 40, 1
    expect_word $s3, 48, 0x1003
    expect_word $s3, 56, 1
    expect_word $s3, 64, 7
    expect_word $s3, 72, 11
    expect_word $s3, 80, 22
    expect_word $s3, 88, 33
    ld.d $s5, $s3, 0
    .if \id == 3
    li.d $t0, {timer_page}
.Lcall_irq:
    ld.d $t1, $t0, 0
    beqz $t1, .Lcall_irq
    dbar 0
    ipc_call $s4, 0x603, $s5, 0, 0, 0, 1, -1
    .endif
    move $a0, $s4
    li.d $a1, 0x602
    move $a2, $s5
    li.d $a3, 0
    ld.d $a4, $s3, 72
    ld.d $t0, $s3, 80
    add.d $a4, $a4, $t0
    ld.d $t0, $s3, 88
    add.d $a4, $a4, $t0
    li.d $a5, 0
    move $a7, $s2
    syscall 0
    bnez $a0, .Luser_fail
    ipc_call $s4, 0x602, $s5, 0, 66, -6, 0, 0
    .endm
    receive_call 2
    receive_call 3
    .macro receive_short id
    move $a0, $s4
    li.d $a1, 0x60e
    move $a2, $s6
    li.d $a3, 0
    li.d $a4, 0
    li.d $a5, 0
    move $a7, $s2
    syscall 0
    .if \id == 4
    .globl glenda_user_short_return
glenda_user_short_return:
    .endif
    expect_reg $a0, 0
    expect_reg $a1, 9
    expect_reg $a2, \id
    expect_reg $a3, 3
    expect_reg $a4, 10
    expect_reg $a5, 20
    move $s5, $a2
    add.d $s7, $a4, $a5
    expect_word $s3, 0, 3
    expect_word $s3, 88, 33
    .if \id == 5
    li.d $t0, {timer_page}
    li.d $t2, 2
.Lshort_irq:
    ld.d $t1, $t0, 0
    bne $t1, $t2, .Lshort_irq
    dbar 0
    ipc_call $s4, 0x603, $s5, 0, 0, 0, 1, -1
    .endif
    move $a0, $s4
    li.d $a1, 0x602
    move $a2, $s5
    li.d $a3, 0
    move $a4, $s7
    li.d $a5, 0
    move $a7, $s2
    syscall 0
    bnez $a0, .Luser_fail
    ipc_call $s4, 0x602, $s5, 0, 30, -6, 0, 0
    .endm
    receive_short 4
    receive_short 5
    .if {rounds}
    .macro serve_bench op, count
    li.d $fp, \count
8:
    addi.d $s5, $s5, 1
    move $a0, $s4
    li.d $a1, \op
    move $a2, $s6
    li.d $a3, 0
    li.d $a4, 0
    li.d $a5, 0
    move $a7, $s2
    syscall 0
    bnez $a0, .Luser_fail
    .if \op == 0x60e
    expect_reg $a1, 9
    bne $a2, $s5, .Luser_fail
    expect_reg $a3, 3
    add.d $a4, $a4, $a5
    .else
    bne $a1, $s5, .Luser_fail
    expect_reg $a2, 3
    dbar 0
    expect_word $s3, 8, 9
    ld.d $a4, $s3, 72
    ld.d $t0, $s3, 80
    add.d $a4, $a4, $t0
    .endif
    move $a0, $s4
    li.d $a1, 0x602
    move $a2, $s5
    li.d $a3, 0
    li.d $a5, 0
    move $a7, $s2
    syscall 0
    bnez $a0, .Luser_fail
    addi.d $fp, $fp, -1
    bnez $fp, 8b
    .endm
    serve_bench 0x60e, {rounds}
    serve_bench 0x615, 2*{rounds}
    serve_bench 0x60e, {rounds}
    .endif
    ipc_call $s4, 0x615, $s6, 0, 0, -11, 0, 0
.Luser_ok:
    li.d $a2, 0
    b .Luser_exit
.Luser_fail:
    li.d $a2, 1
.Luser_exit:
    move $a0, $s1
    li.d $a1, 0x526
    li.d $a3, 0
    li.d $a4, 0
    li.d $a5, 0
    move $a7, $s2
    syscall 0
    break 0
