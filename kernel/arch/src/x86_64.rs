//! Q35 BSP, four-level IA-32e paging and the native Invoke gateway.
use crate::tasks::Frame;
use core::{
    arch::{asm, global_asm},
    sync::atomic::{AtomicU64, Ordering},
};
use glenda_core::{
    boot::BootInfo,
    invoke::{Reply, SELF, SPACE},
};
#[path = "x86_64/interrupts.rs"]
mod interrupts;
pub use interrupts::*;

pub const MACHINE: u16 = 62;
pub const BITS: u8 = 48;
pub const TOP: u32 = 39;
pub const DIRECT: u64 = 0xffff_8000_0000_0000;
pub const UART_PA: u64 = 0;
const PA: u64 = 0x000f_ffff_ffff_f000;

global_asm!(
    r#"
.section .text.boot,"ax"
.global _start
_start:
    cli
    cld
    mov r8, rsp
    call glenda_boot
    ud2
.section .text.first,"ax"
.global glenda_first
glenda_first:
    call glenda_first_main
    ud2
.text
.global glenda_invoke
glenda_invoke:
    // Translate §3 into the private SysV dispatcher. On entry RSP is
    // 8 mod 16. Place the last two arguments below a private Reply.
    sub rsp, 40
    mov [rsp], rax
    lea rax, [rsp + 16]
    mov [rsp + 8], rax
    mov rcx, r10
    call glenda_dispatch
    mov rax, [rsp + 16]
    mov rdx, [rsp + 24]
    mov r8, [rsp + 32]
    add rsp, 40
    ret
.global glenda_leaf_call
glenda_leaf_call:
    push rbp
    mov rbp, rsp
    mov rsp, rsi
    mov rax, rdi
    mov rdi, rdx
    mov rsi, rcx
    call rax
    mov rsp, rbp
    pop rbp
    ret
"#
);

pub fn input(port: u16) -> u8 {
    let value;
    // SAFETY: Only kernel-owned I/O ports are accessed at CPL0.
    unsafe {
        asm!("in al,dx",in("dx")port,out("al")value,options(nostack));
    }
    value
}
pub fn output(port: u16, value: u8) {
    // SAFETY: Only kernel-owned I/O ports are accessed at CPL0.
    unsafe {
        asm!("out dx,al",in("dx")port,in("al")value,options(nostack));
    }
}
pub fn put(byte: u8) {
    while input(0x3fd) & 32 == 0 {
        core::hint::spin_loop()
    }
    output(0x3f8, byte)
}
pub fn serial_read() -> Option<u8> {
    (input(0x3fd) & 1 != 0).then(|| input(0x3f8))
}
pub fn root() -> u64 {
    let value: u64;
    // SAFETY: CPL0 may query CR3.
    unsafe {
        asm!("mov {},cr3",out(reg)value,options(nostack,nomem));
    }
    value & PA
}
pub fn control() -> u64 {
    let value;
    // SAFETY: CPL0 may query CR0.
    unsafe {
        asm!("mov {},cr0",out(reg)value,options(nostack,nomem));
    }
    value
}
pub fn translation() -> u64 {
    let value;
    // SAFETY: CPL0 may query CR4.
    unsafe {
        asm!("mov {},cr4",out(reg)value,options(nostack,nomem));
    }
    value
}
pub fn verify(boot: &BootInfo<'_>) -> bool {
    for (port, value) in [(1, 0), (3, 0x80), (0, 1), (1, 0), (3, 3), (2, 7), (4, 3)] {
        output(0x3f8 + port, value)
    }
    boot.cpu_count() >= 1
        && boot.pa_bits() <= 52
        && boot.clock_hz() != 0
        && control() & 0x80010001 == 0x80010001
        && translation() & (1 << 12) == 0
        && boot.cpus().find(|c| c.flags == 3).is_some_and(|c| interrupts::init(c.index as usize, true))
}
pub fn ticks() -> u64 {
    // SAFETY: TSC and SSE2 ordering fences are available in long mode.
    unsafe {
        core::arch::x86_64::_mm_lfence();
        core::arch::x86_64::_rdtsc()
    }
}
pub fn table(pa: u64) -> u64 {
    pa | 7
}
pub fn child(pte: u64) -> Option<u64> {
    (pte & 0x81 == 1).then_some(pte & PA)
}
pub fn leaf(pa: u64, flags: u32, attr: u16, block: bool) -> u64 {
    pa | 1
        | u64::from(flags & 2)
        | u64::from(flags & crate::paging::USER != 0) << 2
        | u64::from(block) << 7
        | if attr == 2 { 24 } else { 0 }
        | u64::from(flags & 4 == 0) << 63
}
pub fn activate(root: u64, _low: u64) {
    // SAFETY: The validated root preserves kernel code, stack and data.
    unsafe { asm!("mov cr3,{}",in(reg) root,options(nostack)) }
}
pub fn retire_user(kernel: u64, _: u64) {
    activate(kernel, 0)
}
// User roots are always installed with a full non-PCID flush on entry.
pub fn publish_user(_: u64) {}
pub fn invalidate_alias(va: u64) {
    // SAFETY: Invalidate a single local translation before reusing the page.
    unsafe { asm!("invlpg [{}]",in(reg)va,options(nostack)) }
}
pub fn publish_code(_: u64, _: u64) {
    core::arch::x86_64::__cpuid(0);
}
pub fn launch(boot: &BootInfo<'_>) -> ! {
    // SAFETY: Pinned RX code and its dedicated aligned stack.
    unsafe {
        asm!("mov rsp,r10","jmp r11",in("r10") boot.first_sp(),in("r11")boot.first_pc(),
        in("rdi")SELF,in("rsi")SPACE,in("rdx")boot.tx(),in("rcx")boot.rx(),options(noreturn))
    }
}
pub fn invoke(entry: u64, number: u64, h: u64, m: u64, args: [u64; 4]) -> Reply {
    let (status, v0, v1);
    // SAFETY: The checked gateway is the linked glenda_invoke. The kernel
    // target disables the red zone. The call restores SP and all nonvolatile
    // registers and the compiler accounts for the remaining clobbers.
    unsafe {
        asm!("call r11",
             in("r11") entry, inlateout("rax") number => status,
             in("rdi") h, in("rsi") m, inlateout("rdx") args[0] => v0,
             in("r10") args[1], inlateout("r8") args[2] => v1, in("r9") args[3],
             clobber_abi("C"));
    }
    Reply(status, v0, v1)
}
pub fn shutdown() -> ! {
    // SAFETY: Q35 ACPI PM1a S5 power-off register.
    unsafe { asm!("out dx,ax",in("dx")0x604u16,in("ax")0x2000u16) }
    park()
}
pub fn park() -> ! {
    // SAFETY: No live task remains on this CPU.
    unsafe { asm!("cli", "2:", "hlt", "jmp 2b", options(noreturn)) }
}
#[path = "x86_64/secondary.rs"]
mod secondary;
pub use secondary::{prepare_ap, retire_ap, start_cpu};

#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct XState(pub [u64; 104]);
impl XState {
    pub const fn new() -> Self {
        let mut state = Self([0; 104]);
        state.0[3] = 0x1f80;
        state
    }
}
// Native startup opts into FSGSBASE on the BSP. An AP may have installed
// its IDT and idle timer before that decision. Follow the same policy on
// entry to the first native task without extending the Persona ABI.
static USER_TLS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub fn prepare_user(f: &mut Frame) -> bool {
    if USER_TLS.load(Ordering::Acquire)
        && translation() & (1 << 16) == 0
        && enable_user_tls().is_err()
    {
        return false;
    }
    f.flags = (f.flags & 0x240dd5) | 0x202;
    let state = &mut f.xstate.0;
    state[64] &= 7;
    state[65..72].fill(0);
    state[3] = if state[64] & 2 == 0 {
        0x1f80
    } else {
        state[3] & 0xffbf
    };
    [f.pc, f.sp(), f.tls, f.gs]
        .iter()
        .all(|&addr| addr < 1 << 38)
}
pub const SYSCALL: u64 = 256;
pub const USER_SP: usize = 4;
// Indices in Frame.regs. The initial fourth argument is in RCX, while
// SYSCALL uses R10 because hardware uses RCX for the continuation.
pub const START_RX: usize = 1;
pub const INPUTS: [usize; 6] = [7, 6, 2, 10, 8, 9];
pub const OUTPUTS: [usize; 6] = [0, 2, 8, 7, 6, 10];
pub const NUMBER: usize = 0;
static FIXTURE_ROOT: AtomicU64 = AtomicU64::new(0);
pub struct UserState;
impl UserState {
    pub fn initial() -> Self {
        Self
    }
}
pub fn replace_user(root: u64, _: &mut UserState) {
    FIXTURE_ROOT.store(root, Ordering::Relaxed);
}
pub fn permission_fault(cause: u64, address: u64, write: bool) -> bool {
    let fault: u64;
    // SAFETY: IF remains clear from the fault until dispatch.
    unsafe { asm!("mov {},cr2",out(reg)fault) }
    cause & 255 == 14 && cause & 0x400 != 0 && (cause & 0x200 != 0) == write && address == fault
}
pub fn continuation(cause: u64, pc: u64) -> Option<u64> {
    (cause == SYSCALL).then_some(pc)
}
/// Native musl sets the thread pointer using WRFSBASE. SYSCALL and
/// interrupt entry locate the kernel stack without dereferencing user GS.
pub fn enable_user_tls() -> Result<(), &'static str> {
    if core::arch::x86_64::__cpuid_count(7,0).ebx & 1 == 0 {
        return Err("native runtime requires FSGSBASE");
    }
    // SAFETY: CPUID advertises the extension. All other CR4 bits are
    // preserved, and the task switch saves both FS and GS bases.
    unsafe { asm!("mov cr4,{}",in(reg)translation() | (1<<16),options(nostack)); }
    USER_TLS.store(true, Ordering::Release);
    Ok(())
}

pub fn enter_user(root: u64, pc: u64, sp: u64, _kernel_sp: u64, args: [u64; 4]) -> ! {
    let mut f = Frame::new(pc, sp);
    [f.regs[7],f.regs[6],f.regs[2],f.regs[START_RX]]=args;
    FIXTURE_ROOT.store(root, Ordering::Relaxed);
    loop {
        if !prepare_user(&mut f) {
            crate::platform::fail("fixture state")
        }
        // SAFETY: The native fixture has the same pinned mappings as tasks.
        let cause = unsafe { crate::tasks::fixture_run(&mut f, FIXTURE_ROOT.load(Ordering::Relaxed)) };
        // The integer-only fixture can now be interrupted between CMP and
        // Jcc and resumed after the peer has run. Preserve its own flags
        // and segment bases in the unused tail of the diagnostic frame.
        f.regs[29..].copy_from_slice(&[f.tls, f.gs, f.flags]);
        f.pc = crate::user::glenda_user_dispatch(&mut f.regs, cause, f.pc);
        [f.tls, f.gs, f.flags] = [f.regs[29], f.regs[30], f.regs[31]];
    }
}

global_asm!(include_str!("x86_64/fixture.S"),
    rounds=const crate::user::ROUNDS,
    timer_page=const crate::user::TIMER_PAGE,
    rx_page=const crate::user::RX,
    kernel=const crate::platform::BASE as i64);
