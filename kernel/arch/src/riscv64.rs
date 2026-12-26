//! Supervisor-mode Sv39 bootstrap and the native register gateway.

use crate::platform::UART;
use core::arch::{asm, global_asm};
use glenda_core::{
    boot::BootInfo,
    invoke::{Reply, SELF, SPACE},
};

pub const MACHINE: u16 = 243;
pub const BITS: u8 = 39;
pub const TOP: u32 = 30;
pub const DIRECT: u64 = 0xffff_ffc0_0000_0000;
pub const UART_PA: u64 = 0x1000_0000;

// SAFETY: The EFI adapter enters with a mapped private stack and SIE clear.
// The first subject has its own 16-byte aligned stack. The gateway preserves
// registers not designated volatile by ABI 1, including the caller's a6.
global_asm!(
    r#"
.section .text.boot,"ax"
.globl _start
_start:
    lla t0, glenda_riscv64_fault_vector
    csrw stvec, t0
    mv a4, sp
    tail glenda_boot

.section .text.first,"ax"
.globl glenda_first
glenda_first:
    tail glenda_first_main

.section .text,"ax"
.balign 4
.globl glenda_riscv64_fault_vector
.hidden glenda_riscv64_fault_vector
glenda_riscv64_fault_vector:
    csrr a0, scause
    csrr a1, sepc
    csrr a2, stval
    tail glenda_fault

.globl glenda_invoke
glenda_invoke:
    addi sp, sp, -96
    sd ra, 24(sp)
    sd a6, 32(sp)
    sd t1, 40(sp)
    sd t2, 48(sp)
    sd t3, 56(sp)
    sd t4, 64(sp)
    sd t5, 72(sp)
    sd t6, 80(sp)
    mv a6, a7
    mv a7, sp
    call glenda_dispatch
    ld a0, 0(sp)
    ld a1, 8(sp)
    ld a2, 16(sp)
    ld ra, 24(sp)
    ld a6, 32(sp)
    ld t1, 40(sp)
    ld t2, 48(sp)
    ld t3, 56(sp)
    ld t4, 64(sp)
    ld t5, 72(sp)
    ld t6, 80(sp)
    addi sp, sp, 96
    ret
"#
);

fn satp() -> u64 {
    let value: u64;
    // SAFETY: S mode can read its current translation control register.
    unsafe {
        asm!("csrr {}, satp", out(reg) value, options(nostack, nomem));
    }
    value
}

pub fn root() -> u64 {
    (satp() & ((1 << 44) - 1)) << 12
}
pub fn ticks() -> u64 {
    let value: u64;
    // SAFETY: The SBI platform grants S mode access to the time CSR.
    unsafe {
        asm!("rdtime {}", out(reg) value, options(nostack, nomem));
    }
    value
}

pub fn verify(boot: &BootInfo<'_>) -> bool {
    let status: u64;
    // SAFETY: Read-only snapshot in S mode, before unmasking interrupts.
    unsafe {
        asm!("csrr {}, sstatus", out(reg) status, options(nostack, nomem));
    }
    satp() >> 60 == 8 && status & 2 == 0 && boot.pa_bits() <= 56 && ticks() != 0
}

pub fn put(byte: u8) {
    let base = UART as *mut u8;
    // SAFETY: Both roots map the QEMU virt 16550 page with device semantics.
    unsafe {
        while base.add(5).read_volatile() & 32 == 0 {
            core::hint::spin_loop();
        }
        base.write_volatile(byte);
    }
}

pub fn table(pa: u64) -> u64 {
    (pa >> 2) | 1
}
pub fn child(pte: u64) -> Option<u64> {
    (pte & 15 == 1).then_some((pte >> 10) << 12)
}
pub fn leaf(pa: u64, flags: u32, _attr: u16, _block: bool) -> u64 {
    let user = if flags & crate::paging::USER != 0 {
        1 << 4
    } else {
        0
    };
    (pa >> 2) | 0xc1 | user | ((flags & 7) as u64) << 1
}

fn switch_root(root: u64) {
    // SAFETY: The kernel half is identical. ASID 0 is reused for every
    // switch; order stores and retire all old translations before access.
    unsafe {
        asm!("csrw satp, {}", "sfence.vma",
            in(reg) ((8u64 << 60) | (root >> 12)), options(nostack));
    }
}

pub fn retire_user(kernel: u64, _: u64) {
    switch_root(kernel);
}

pub fn publish_user(root: u64) {
    let status: u64;
    // SAFETY: S-mode cannot fetch from U pages, and clearing SUM forbids
    // data access. No resident service sets it; trap return restores it clear.
    unsafe {
        asm!("csrc sstatus, {sum}", "csrr {status}, sstatus",
            sum = in(reg) 1u64 << 18, status = out(reg) status, options(nostack));
    }
    if status & (1 << 18) != 0 {
        crate::platform::fail("resident SUM");
    }
    switch_root(root);
}

pub fn invalidate_alias(va: u64) {
    // SAFETY: One supervisor leaf changes permissions in the shared high
    // half. Fence this VA in every local address space.
    unsafe { asm!("sfence.vma {}, zero", in(reg) va, options(nostack)) }
}

pub fn activate(root: u64, _low: u64) {
    // SAFETY: Current PC, trap vector, and active stack are mapped identically
    // by both roots. Full local invalidation precedes the first new access.
    unsafe {
        asm!("sfence.vma", "csrw satp, {}", "sfence.vma", "fence.i",
            in(reg) ((8u64 << 60) | (root >> 12)), options(nostack));
    }
}

pub fn launch(boot: &BootInfo<'_>) -> ! {
    // SAFETY: The validated RX entry and stack are pinned in the host root.
    // The transfer has no return address and no Rust locals survive it.
    unsafe {
        asm!("mv sp, t0", "jr t1",
            in("t0") boot.first_sp(), in("t1") boot.first_pc(),
            in("a0") SELF, in("a1") SPACE, in("a2") boot.tx(), in("a3") boot.rx(),
            options(noreturn));
    }
}

pub fn invoke(entry: u64, number: u64, h: u64, m: u64, args: [u64; 4]) -> Reply {
    let (status, v0, v1);
    // SAFETY: entry has been checked against the linked gateway. The gateway
    // follows the trusted Invoke convention and restores the current SP.
    unsafe {
        asm!("jalr ra, t0, 0",
            in("t0") entry, in("a7") number, inlateout("a0") h => status,
            inlateout("a1") m => v0, inlateout("a2") args[0] => v1,
            in("a3") args[1], in("a4") args[2], in("a5") args[3], clobber_abi("C"));
    }
    Reply(status, v0, v1)
}

pub fn shutdown() -> ! {
    let _ = sbi_rt::system_reset(sbi_rt::Shutdown, sbi_rt::NoReason);
    park()
}

// SAFETY: OpenSBI provides hart ID and the physical address of the private
// eight-word mailbox. A temporary Sv39 root maps just this low trampoline
// plus the high kernel. The high continuation switches to the final root.
global_asm!(
    r#"
.section .text.secondary,"ax"
.balign 4096
.globl glenda_secondary
glenda_secondary:
    csrci sstatus, 2
    csrw sie, zero
    fence r, rw
    ld t0, 0(a1)
    ld t1, 8(a1)
    ld t2, 16(a1)
    ld sp, 24(a1)
    ld t3, 32(a1)
    mv a1, a0
    mv a0, t3
    li t4, 8
    slli t4, t4, 60
    srli t0, t0, 12
    srli t1, t1, 12
    or t0, t0, t4
    or t1, t1, t4
    sfence.vma
    csrw satp, t0
    sfence.vma
    jr t2
.globl glenda_secondary_high
glenda_secondary_high:
    csrw satp, t1
    sfence.vma
    fence.i
    lla t0, glenda_riscv64_fault_vector
    csrw stvec, t0
    tail glenda_secondary_main
"#
);

pub fn control() -> u64 {
    0
}
pub fn translation() -> u64 {
    0
}

pub fn start_cpu(id: u64, entry: u64, context: u64) -> i64 {
    // SAFETY: Publish both the mailbox and its page tables before HSM.
    unsafe {
        asm!("fence rw, rw", options(nostack));
    }
    sbi_rt::hart_start(id as usize, entry as usize, context as usize).error as i64
}

pub const TIMER_CAUSE: u64 = (1 << 63) | 5;

pub fn setup_timer(_: &BootInfo<'_>) -> Result<(), &'static str> {
    // SAFETY: SIE is clear in the kernel. Retire firmware interrupt enables.
    unsafe {
        asm!("csrw sie, zero", options(nostack));
    }
    Ok(())
}

pub fn arm_timer(deadline: u64) -> Result<(), &'static str> {
    if !sbi_rt::set_timer(deadline).is_ok() {
        return Err("SBI TIME");
    }
    // SAFETY: Only enable the local supervisor timer. SIE remains clear
    // while the caller installs the new deadline and its owner.
    unsafe {
        asm!("csrw sie, {}", in(reg) 1u64 << 5, options(nostack));
    }
    Ok(())
}

/// SIE stays clear. WFI can resume when a locally enabled supervisor
/// interrupt is pending and may return early on implementations using NOP.
pub fn wait_until_timer(deadline: u64) -> Result<(), &'static str> {
    while ticks() < deadline {
        // SAFETY: The current hart armed SBI TIME and enabled STIE.
        unsafe { asm!("wfi", options(nostack)) };
    }
    stop_timer()
}

pub fn acknowledge_timer() -> Result<(), &'static str> {
    stop_timer()
}

pub fn stop_timer() -> Result<(), &'static str> {
    // SAFETY: Stop further timer interrupts before retiring this event.
    unsafe {
        asm!("csrw sie, zero", options(nostack));
    }
    if !sbi_rt::set_timer(u64::MAX).is_ok() {
        return Err("SBI timer stop");
    }
    Ok(())
}

// SAFETY: Interrupts arrive only while the boot CPU is running supervisor
// code on a 16-byte aligned resident stack. Preserve all volatile registers
// and restore sepc without incrementing it. Unexpected traps are fatal.
global_asm!(
    r#"
.section .text,"ax"
.balign 4
.globl glenda_riscv64_budget_irq_vector
.hidden glenda_riscv64_budget_irq_vector
glenda_riscv64_budget_irq_vector:
    addi sp, sp, -256
    sd ra, 0(sp)
    .irp n, 5,6,7,10,11,12,13,14,15,16,17,28,29,30,31
    sd x\n, 8*\n(sp)
    .endr
    csrr t0, scause
    li t1, 0x8000000000000005
    beq t0, t1, 2f
    j glenda_riscv64_fault_vector
2:
    csrr t0, sepc
    sd t0, 152(sp)
    call glenda_budget_irq
    ld t0, 152(sp)
    csrw sepc, t0
    .irp n, 5,6,7,10,11,12,13,14,15,16,17,28,29,30,31
    ld x\n, 8*\n(sp)
    .endr
    ld ra, 0(sp)
    addi sp, sp, 256
    sret
"#
);

pub fn enable_preemption() {
    // SAFETY: The boot CPU has an aligned private stack and an armed timer.
    unsafe {
        asm!("lla {vec}, glenda_riscv64_budget_irq_vector", "csrw stvec, {vec}", "csrsi sstatus, 2", vec = out(reg) _, options(nostack));
    }
}

pub fn disable_preemption() {
    // SAFETY: Mask supervisor interrupts before retiring the timer vector.
    unsafe {
        asm!("csrci sstatus, 2", "lla {vec}, glenda_riscv64_fault_vector", "csrw stvec, {vec}", vec = out(reg) _, options(nostack));
    }
}

pub fn park() -> ! {
    // SAFETY: This hart has no execution permission or outstanding work.
    unsafe {
        asm!("2: wfi", "j 2b", options(noreturn));
    }
}

pub const USER_SP: usize = 2;
pub const START_RX: usize = 13;
pub const INPUTS: [usize; 6] = [10, 11, 12, 13, 14, 15];
pub const OUTPUTS: [usize; 6] = INPUTS;
pub const NUMBER: usize = 17;

pub fn permission_fault(cause: u64, address: u64, write: bool) -> bool {
    let value: u64;
    // SAFETY: The trap handler has exclusive access to this hart's stval.
    unsafe {
        asm!("csrr {}, stval", out(reg) value, options(nomem, nostack));
    }
    value == address && cause == if write { 15 } else { 13 }
}

pub fn continuation(cause: u64, pc: u64) -> Option<u64> {
    if cause == 8 && pc & 1 == 0 {
        pc.checked_add(4)
    } else {
        None
    }
}

// ASID 0 remains the fallback. The sender tests bit 1 of the WARL ASID
// field on first entry. The receiver can use ASID 3 iff that bit sticks.
const NATIVE_SENDER: u64 = 2 << 44;
const NATIVE_RECEIVER: u64 = 3 << 44;

pub fn enter_user(root: u64, pc: u64, sp: u64, kernel_sp: u64, args: [u64; 4]) -> ! {
    unsafe extern "C" {
        fn glenda_enter_user(satp: u64, pc: u64, sp: u64, kernel_sp: u64, b0:u64,b1:u64,b2:u64,b3:u64) -> !;
    }
    // SAFETY: The immutable user mappings and the supervisor-only high half
    // have been prepared. No state remains live on the caller's stack.
    let value = (8 << 60) | NATIVE_SENDER | (root >> 12);
    unsafe { glenda_enter_user(value, pc, sp, kernel_sp, args[0],args[1],args[2],args[3]) }
}

// SAFETY: sscratch always points to the private kernel stack while in U.
// The trap saves all 32 register slots before dispatch. Neither the test
// program nor a user-supplied register can select a kernel return address.
global_asm!(
    r#"
.section .text,"ax"
.globl glenda_enter_user
glenda_enter_user:
    csrw satp, a0
    sfence.vma
    fence.i
    csrw sepc, a1
    csrw sscratch, a3
    lla t0, .Luser_trap
    csrw stvec, t0
    li t0, 32
    csrw sstatus, t0
    mv sp, a2
    mv a0, a4
    mv a1, a5
    mv a2, a6
    mv a3, a7
    .irp n, 1,3,4,5,6,7,8,9,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    li x\n, 0
    .endr
    sret
.balign 4
.Luser_trap:
    csrrw sp, sscratch, sp
    addi sp, sp, -256
    sd zero, 0(sp)
    .irp n, 1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    sd x\n, 8*\n(sp)
    .endr
    csrr t0, sscratch
    sd t0, 16(sp)
    lla t0, glenda_riscv64_fault_vector
    csrw stvec, t0
    mv a0, sp
    csrr a1, scause
    csrr a2, sepc
    call glenda_user_dispatch
    csrw sepc, a0
    lla t0, .Luser_trap
    csrw stvec, t0
    ld t0, 16(sp)
    csrw sscratch, t0
    .irp n, 1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    ld x\n, 8*\n(sp)
    .endr
    addi sp, sp, 256
    csrrw sp, sscratch, sp
    sret

.section .text.user_fixture,"ax"
.balign 4096
.globl glenda_user_fixture
glenda_user_fixture:
    mv s3, a3
    ld s1, 264(s3)
    li s2, 0x474c0001
    li s0, 0x42
    bne a0, s0, .Luser_fail
    ld t0, 296(a3)
    bnez t0, .Luser_fail
    ld t0, 328(a3)
    bnez t0, .Luser_fail
    ld t0, 376(a3)
    bnez t0, .Luser_fail
    li tp, 0x22

    mv a7, s2
    li a1, 1
    li a3, 0
    ecall
    .globl glenda_user_query_return
glenda_user_query_return:
    bnez a0, .Luser_fail
    li t0, 2
    bne a1, t0, .Luser_fail
    li t0, 1
    bne a2, t0, .Luser_fail
    li t0, {timer_page}
    li t1, 0x1000000
.Lwait_timer:
    ld t2, 0(t0)
    bnez t2, .Lresume
    addi t1, t1, -1
    bnez t1, .Lwait_timer
    j .Luser_fail
.Lresume:
    fence r, rw
    bne t2, a2, .Luser_fail
    li t0, {rx_page}
    .option push
    .option norvc
    .globl glenda_user_write_rx
glenda_user_write_rx:
    sd zero, 0(t0)
    li t0, {kernel}
    .globl glenda_user_read_kernel
glenda_user_read_kernel:
    ld t1, 0(t0)
    .option pop
    li t0, 0x22
    bne tp, t0, .Luser_fail
    .macro reject num, method, handle, error
    li a7, \num
    li a0, \handle
    li a1, \method
    li a2, 0
    ecall
    li t0, \error
    bne a0, t0, .Luser_fail
    bnez a1, .Luser_fail
    bnez a2, .Luser_fail
    .endm
    reject 0, 1, 0x42, -1
    reject 0x474c0001, 255, 0x42, -2
    reject 0x474c0001, 1, 5, -3
    reject 0x474c0001, 0x101, 0x42, -4
    reject 0x474c0001, 0x203, 0x42, -5
    li a0, 0x42
    li a1, 4
    ecall
    bnez a0, .Luser_fail
    bnez a1, .Luser_fail
    bnez a2, .Luser_fail
    reject 0x474c0001, 1, 0x42, -3

    // Both callers use private windows. Keep RX and self across context switches.
    .macro expect_reg reg, val
    li t1, \val
    bne \reg, t1, .Luser_fail
    .endm
    .macro expect_word base, off, val
    ld t0, \off(\base)
    expect_reg t0, \val
    .endm
    .macro ipc_call handle, method, p0, p1, p2, status, out0, out1, p3=0
    mv a0, \handle
    li a1, \method
    mv a2, \p0
    li a3, \p1
    li a4, \p2
    li a5, \p3
    mv a7, s2
    ecall
    expect_reg a0, \status
    expect_reg a1, \out0
    expect_reg a2, \out1
    .endm
    .macro submit_one cookie, first, head, status, value
    // Fresh SQ slots start zeroed. Write only the live fields.
    li t0, 0x46
    sd t0, 0(s4)
    li t0, \cookie
    sd t0, 8(s4)
    li t0, 3
    sw t0, 40(s4)
    li t0, 2
    sh t0, 44(s4)
    li t0, 0x6261
    sh t0, 64(s4)
    fence rw, w
    li t0, 1
    ipc_call s1, 0x510, t0, \first, 1, 0, 1, \head
    expect_reg tp, 0x22
    expect_word s3, 64, \head
    .if \first
    li t0, 1
    ipc_call s1, 0x512, t0, \cookie, 0, 0, 0, 0
    .endif
    expect_word s3, 128, \head
    fence r, rw
    expect_word s5, 0, \cookie
    expect_word s5, 8, \status
    expect_word s5, 16, 0
    expect_word s5, 24, \value
    expect_word s5, 32, \head
    expect_word s5, 40, 0
    expect_word s5, 48, 1
    .endm
    .macro ack_to head
    fence rw, w
    li t0, 1
    ipc_call s1, 0x511, t0, \head, 0, 0, \head, \head
    expect_word s3, 72, \head
    .endm

    ld s4, 40(s3)
    li t0, 2048
    add s4, s4, t0
    add s5, s3, t0
    submit_one 17, 0, 1, 0, 2
    ld s6, 56(s3)
    ipc_call s6, 0x702, zero, 0, 0, 0, 1, 2
    li t0, 2
    ipc_call s6, 0x703, t0, 1, 0, 0, 1, 2
    li t0, 2
    ipc_call s6, 0x703, t0, 1, 0, -11, 0, 0
    ack_to 1

    ld t0, 32(s3)
    andi t0, t0, 256
    beqz t0, .Lqueued
    li s7, 0x46
    li s8, 7
    ipc_call s7, 0x60f, s8, 11, 22, 0, 0, 66, 33
    expect_word s3, 192, 2
    ipc_call s7, 0x60f, s8, 11, 22, -16, 3, 2, 33
    ipc_call s7, 0x60f, s8, 11, 22, -10, 0, 0, 33
    li s9, 1
    ipc_call s1, 0x517, s9, 3, 0, -11, 0, 0
    ipc_call s1, 0x517, s9, 3, 1, -12, 0, 0
    ipc_call s1, 0x518, s9, 3, 0, 0, 0, 0
    ipc_call s1, 0x517, s9, 3, -1, 0, 0, 66
    ipc_call s1, 0x517, s9, 3, 0, -6, 0, 0
    ipc_call s6, 0x702, zero, 0, 0, 0, 1, 3
    expect_reg tp, 0x22
    expect_word s3, 64, 1
    expect_word s3, 72, 1
    expect_word s3, 128, 1
    expect_word s3, 192, 3
    li s7, 0x49
    li s8, 3
    ipc_call s7, 0x60d, s8, 10, 20, 0, 0, 30, 41
    expect_word s3, 192, 3
    ipc_call s7, 0x60d, s8, 10, 20, -16, 41, 1, 41
    ipc_call s7, 0x60f, s8, 11, 22, -10, 0, 0, 33
    ipc_call s1, 0x517, s9, 41, 0, -6, 0, 0
    ipc_call s1, 0x515, s9, 41, 0, -11, 0, 0
    ipc_call s1, 0x515, s9, 41, 1, -12, 0, 0
    ipc_call s1, 0x516, s9, 41, 0, 0, 0, 0
    ipc_call s1, 0x515, s9, 41, -1, 0, 0, 30
    ipc_call s1, 0x515, s9, 41, 0, -6, 0, 0
    ipc_call s6, 0x702, zero, 0, 0, 0, 1, 4
    expect_word s3, 64, 1
    expect_word s3, 72, 1
    expect_word s3, 128, 1
    expect_word s3, 192, 4
    .if {rounds}
    .macro send_bench op, extra, count
    li s9, \count
8:
    ipc_call s7, \op, s8, 10, 20, 0, 0, 30, \extra
    addi s9, s9, -1
    bnez s9, 8b
    .endm
    send_bench 0x60d, 41, {rounds}
    send_bench 0x60f, 0, 2*{rounds}
    send_bench 0x60d, 41, {rounds}
    expect_word s3, 64, 1
    expect_word s3, 72, 1
    expect_word s3, 128, 1
    expect_word s3, 192, 4
    .endif
.Lqueued:
    // Leave this message queued for cancellation.
    addi s4, s4, 128
    addi s5, s5, 128
    submit_one 18, 1, 2, -13, 0
    ack_to 2
    j .Luser_ok

.balign 4
.globl glenda_receiver_fixture
glenda_receiver_fixture:
    mv s3, a3
    ld s1, 264(s3)
    li s2, 0x474c0001
    expect_reg a0, 0x47
    mv s4, a0
    expect_reg tp, 0
    expect_word s3, 312, 3
    li t0, 1
    ipc_call s4, 0x601, t0, 0, 0, 0, 1, 0
    // RX.Control has a 32-byte header before the Receive record.
    addi s3, s3, 1056
    ld s5, 0(s3)
    beqz s5, .Luser_fail
    expect_word s3, 8, 0
    expect_word s3, 24, 2
    expect_word s3, 32, 3
    expect_word s3, 40, 2
    expect_word s3, 48, 1
    expect_word s3, 64, 0x6261
    li tp, 0x33
    ipc_call s4, 0x602, s5, 0, 2, 0, 0, 0
    ipc_call s4, 0x602, s5, 0, 2, -6, 0, 0
    ld t0, -1024(s3)
    andi t0, t0, 256
    beqz t0, .Luser_ok
    li s6, -1
    .macro receive_call id
    ipc_call s4, 0x615, s6, 0, 0, 0, \id, 7
    fence r, rw
    expect_reg tp, 0x33
    lw t0, -24(s3)
    expect_reg t0, 0x615
    lhu t0, -20(s3)
    expect_reg t0, 128
    lhu t0, -18(s3)
    expect_reg t0, 1
    expect_word s3, 0, \id
    expect_word s3, 8, 0
    expect_word s3, 16, 2
    expect_word s3, 24, 1
    expect_word s3, 32, 0x1001
    expect_word s3, 40, 1
    expect_word s3, 48, 0x1003
    expect_word s3, 56, 1
    expect_word s3, 64, 7
    expect_word s3, 72, 11
    expect_word s3, 80, 22
    expect_word s3, 88, 33
    ld s5, 0(s3)
    .if \id == 3
    li t0, {timer_page}
.Lcall_irq:
    ld t1, 0(t0)
    beqz t1, .Lcall_irq
    fence r, rw
    ipc_call s4, 0x603, s5, 0, 0, 0, 1, -1
    .endif
    mv a0, s4
    li a1, 0x602
    mv a2, s5
    li a3, 0
    ld a4, 72(s3)
    ld t0, 80(s3)
    add a4, a4, t0
    ld t0, 88(s3)
    add a4, a4, t0
    li a5, 0
    mv a7, s2
    ecall
    bnez a0, .Luser_fail
    ipc_call s4, 0x602, s5, 0, 66, -6, 0, 0
    .endm
    receive_call 2
    receive_call 3
    .macro receive_short id
    mv a0, s4
    li a1, 0x60e
    mv a2, s6
    li a3, 0
    li a4, 0
    li a5, 0
    mv a7, s2
    ecall
    .if \id == 4
    .globl glenda_user_short_return
glenda_user_short_return:
    .endif
    expect_reg a0, 0
    expect_reg a1, 9
    expect_reg a2, \id
    expect_reg a3, 3
    expect_reg a4, 10
    expect_reg a5, 20
    mv s5, a2
    add s7, a4, a5
    expect_word s3, 0, 3
    expect_word s3, 88, 33
    .if \id == 5
    li t0, {timer_page}
    li t2, 2
.Lshort_irq:
    ld t1, 0(t0)
    bne t1, t2, .Lshort_irq
    fence r, rw
    ipc_call s4, 0x603, s5, 0, 0, 0, 1, -1
    .endif
    mv a0, s4
    li a1, 0x602
    mv a2, s5
    li a3, 0
    mv a4, s7
    li a5, 0
    mv a7, s2
    ecall
    bnez a0, .Luser_fail
    ipc_call s4, 0x602, s5, 0, 30, -6, 0, 0
    .endm
    receive_short 4
    receive_short 5
    .if {rounds}
    .macro serve_bench op, count
    li s9, \count
8:
    addi s5, s5, 1
    mv a0, s4
    li a1, \op
    mv a2, s6
    li a3, 0
    li a4, 0
    li a5, 0
    mv a7, s2
    ecall
    bnez a0, .Luser_fail
    .if \op == 0x60e
    expect_reg a1, 9
    bne a2, s5, .Luser_fail
    expect_reg a3, 3
    add a4, a4, a5
    .else
    bne a1, s5, .Luser_fail
    expect_reg a2, 3
    fence r, rw
    expect_word s3, 8, 9
    ld a4, 72(s3)
    ld t0, 80(s3)
    add a4, a4, t0
    .endif
    mv a0, s4
    li a1, 0x602
    mv a2, s5
    li a3, 0
    li a5, 0
    mv a7, s2
    ecall
    bnez a0, .Luser_fail
    addi s9, s9, -1
    bnez s9, 8b
    .endm
    serve_bench 0x60e, {rounds}
    serve_bench 0x615, 2*{rounds}
    serve_bench 0x60e, {rounds}
    .endif
    ipc_call s4, 0x615, s6, 0, 0, -11, 0, 0
.Luser_ok:
    li a2, 0
    j .Luser_exit
.Luser_fail:
    li a2, 1
.Luser_exit:
    mv a0, s1
    li a1, 0x526
    li a3, 0
    li a4, 0
    li a5, 0
    mv a7, s2
    ecall
    unimp
"#,
    rounds = const crate::user::ROUNDS,
    timer_page = const crate::user::TIMER_PAGE,
    rx_page = const crate::user::RX,
    kernel = const crate::platform::BASE as i64
);

pub fn publish_code(_va: u64, _bytes: u64) {
    // SAFETY: Local publication while all secondary CPUs are still stopped.
    unsafe {
        asm!("fence rw, rw", "fence.i", options(nostack));
    }
}

// SAFETY: The verified C ABI leaf preserves s0. Both stack tops are aligned
// to 16 bytes. Save the caller's gp and tp on the resident stack as well.
global_asm!(
    r#"
.section .text,"ax"
.globl glenda_leaf_call
glenda_leaf_call:
    addi sp, sp, -32
    sd ra, 0(sp)
    sd s0, 8(sp)
    sd gp, 16(sp)
    sd tp, 24(sp)
    mv s0, sp
    mv t0, a0
    mv sp, a1
    mv a0, a2
    mv a1, a3
    jalr ra, t0, 0
    mv sp, s0
    ld ra, 0(sp)
    ld s0, 8(sp)
    ld gp, 16(sp)
    ld tp, 24(sp)
    addi sp, sp, 32
    ret
"#
);

/// The integer frame already includes tp. Both fixtures run with identical
/// U-mode return status and floating point and vector state disabled.
pub struct UserState(u64);
impl UserState {
    pub fn initial() -> Self {
        // Called once while the sender is still active. ASID bits are
        // implemented from the low end. With ASIDLEN 0 or 1, both use 0.
        Self(if satp() & NATIVE_SENDER != 0 {
            NATIVE_RECEIVER
        } else {
            0
        })
    }
}
pub fn replace_user(root: u64, incoming: &mut UserState) {
    if incoming.0 == 0 {
        switch_root(root);
        return;
    }
    let old: u64;
    // SAFETY: glenda_enter_user issued sfence.vma and fence.i for both
    // pinned roots and their shared RX code. Neither PTEs nor code change
    // after that point. The local hart never recycles a native ASID.
    unsafe {
        asm!("csrrw {old}, satp, {new}", old = out(reg) old,
            new = in(reg) (8u64 << 60) | incoming.0 | (root >> 12), options(nostack));
    }
    incoming.0 = old & (0xffff << 44);
}
