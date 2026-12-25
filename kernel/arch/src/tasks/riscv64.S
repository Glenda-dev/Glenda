.section .text,"ax"
.option push
.option arch, +f, +d
.balign 4
.globl glenda_task_run
.hidden glenda_task_run
glenda_task_run:
    # Preserve the integer kernel ABI, including the kernel gp and tp.
    addi sp, sp, -176
    sd a0, 0(sp)
    .irp n, 1,3,4,8,9,18,19,20,21,22,23,24,25,26,27
    .if \n < 10
    sd x\n, 8*\n(sp)
    .else
    sd x\n, 8*(\n-8)(sp)
    .endif
    .endr
    csrr t0, sscratch
    csrr t1, stvec
    csrr t3, sstatus
    sd t0, 16(sp)
    sd t1, 40(sp)
    sd t3, 56(sp)

    # Vm::resume_root installed the task root with SUM clear. Its kernel
    # half stays live on trap entry. Only a mutation or switch detaches it.
    # Refuse to return to userspace on a mismatched root or with SUM set.
    srli a1, a1, 12
    li t0, 8 << 60
    or a1, a1, t0
    csrr t0, satp
    bne a1, t0, .Ltask_bad_root
    srli t0, t3, 18
    andi t0, t0, 1
    bnez t0, .Ltask_bad_root
    # publish_code issues fence.i at every executable transition.

    # SPP=0, SPIE=1, FS=Dirty. The kernel uses the soft-float ABI.
    li t0, 0x6020
    csrw sstatus, t0
    ld t0, {pc}(a0)
    csrw sepc, t0
    lw t0, {fcsr}(a0)
    csrw fcsr, t0
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    fld f\n, {fp}+8*\n(a0)
    .endr
    csrw sscratch, sp
    lla t0, .Ltask_trap
    csrw stvec, t0
    .irp n, 1,2,3,4,5,6,7,8,9,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,10
    ld x\n, 8*\n(a0)
    .endr
    sret

.balign 4
.Ltask_trap:
    csrrw sp, sscratch, sp
    sd a0, 160(sp)
    ld a0, 0(sp)
    .irp n, 0,1,3,4,5,6,7,8,9,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    sd x\n, 8*\n(a0)
    .endr
    ld t0, 160(sp)
    sd t0, 80(a0)
    csrr t0, sscratch
    sd t0, 16(a0)
    csrr t0, sepc
    sd t0, {pc}(a0)
    csrr t0, fcsr
    sw t0, {fcsr}(a0)
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    fsd f\n, {fp}+8*\n(a0)
    .endr
    # A trap need not clear an LR reservation. Use a dead stack slot.
    addi t0, sp, 160
    sc.d zero, zero, (t0)
    csrr a0, scause
    csrr a1, stval
    ld t0, 16(sp)
    ld t1, 40(sp)
    ld t3, 56(sp)
    csrw sscratch, t0
    csrw stvec, t1
    csrw sstatus, t3
    .irp n, 1,3,4,8,9,18,19,20,21,22,23,24,25,26,27
    .if \n < 10
    ld x\n, 8*\n(sp)
    .else
    ld x\n, 8*(\n-8)(sp)
    .endif
    .endr
    addi sp, sp, 176
    ret
.Ltask_bad_root:
    j glenda_riscv64_fault_vector
.option pop
