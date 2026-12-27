//! Transitions between a processor and one exclusively owned user context.

use crate::machine;
use core::{arch::global_asm, mem::offset_of};

/// Integer register numbers match the ISA. Slot 31 holds SP on AArch64.
/// On RV64, x4 is authoritative on entry and copied to `tls` on exit.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
#[cfg_attr(target_arch = "loongarch64", repr(align(32)))]
pub struct Frame {
    pub regs: [u64; 32],
    pub pc: u64,
    pub tls: u64,
    /// Only NZCV is restored on AArch64. RV64 has no user condition flags.
    pub flags: u64,
    #[cfg(target_arch = "x86_64")]
    pub gs: u64,
    #[cfg(target_arch = "x86_64")]
    pub xstate: machine::XState,
    #[cfg(target_arch = "aarch64")]
    pub fpcr: u32,
    #[cfg(target_arch = "aarch64")]
    pub fpsr: u32,
    #[cfg(target_arch = "loongarch64")]
    pub(crate) lasx: u64,
    #[cfg(target_arch = "loongarch64")]
    pub fp: [[u64; 4]; 32],
    #[cfg(target_arch = "aarch64")]
    // One little-endian word pair per Q register, matching the control page.
    pub fp: [[u64; 2]; 32],
    #[cfg(any(target_arch = "riscv64", target_arch = "loongarch64"))]
    pub fcsr: u32,
    #[cfg(target_arch = "riscv64")]
    pub fp: [u64; 32],
    #[cfg(target_arch = "loongarch64")]
    pub fcc: [u8; 8],
}

#[cfg(any(target_arch = "aarch64", target_arch = "loongarch64"))]
const _: () = assert!(offset_of!(Frame, fp).is_multiple_of(16));
#[cfg(target_arch = "loongarch64")]
const _: () = assert!(offset_of!(Frame, fp).is_multiple_of(32));

impl Frame {
    pub const fn new(pc: u64, sp: u64) -> Self {
        let mut regs = [0; 32];
        regs[machine::USER_SP] = sp;
        Self {
            regs,
            pc,
            tls: 0,
            flags: 0,
            #[cfg(target_arch = "x86_64")]
            gs: 0,
            #[cfg(target_arch = "x86_64")]
            xstate: machine::XState::new(),
            #[cfg(target_arch = "aarch64")]
            fpcr: 0,
            #[cfg(target_arch = "aarch64")]
            fpsr: 0,
            #[cfg(any(target_arch = "riscv64", target_arch = "loongarch64"))]
            fcsr: 0,
            #[cfg(target_arch = "aarch64")]
            fp: [[0; 2]; 32],
            #[cfg(target_arch = "loongarch64")]
            fp: [[0; 4]; 32],
            #[cfg(target_arch = "loongarch64")]
            lasx: 0,
            #[cfg(target_arch = "riscv64")]
            fp: [0; 32],
            #[cfg(target_arch = "loongarch64")]
            fcc: [0; 8],
        }
    }

    pub const fn sp(&self) -> u64 {
        self.regs[machine::USER_SP]
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Trap {
    Syscall,
    Fault {
        address: u64,
        write: bool,
        execute: bool,
    },
    Timer,
    Exception {
        cause: u64,
        value: u64,
    },
}

#[repr(C)]
struct Syndrome {
    cause: u64,
    value: u64,
}

unsafe extern "C" {
    fn glenda_task_run(frame: *mut Frame, root: u64) -> Syndrome;
}

/// Resume until the next trap. The saved PC has advanced for a syscall.
/// Timer delivery retires the one-shot event. The caller owns rearming.
///
/// # Safety
/// Call on the boot CPU or an initialized AMD64, EL1 or RV64 user CPU, with interrupts
/// masked and only the local timer eligible for delivery. The caller owns the CPU and its FP unit exclusively.
/// The pinned private root must share the kernel mappings, including the
/// stack and frame. User access must be confined to the task's own pages.
/// Keep all mappings stable until return. RV64 requires the F and D extensions,
/// the task root already installed and SUM clear.
pub unsafe fn run(frame: &mut Frame, root: u64) -> Trap {
    // SAFETY: Same contract, without interrupt admission.
    unsafe { resume(None, frame, root) }
}

/// # Safety
/// Same as run, with the scheduler IPI also eligible. The caller owns
/// the local online CPU identified by index.
pub(crate) unsafe fn run_on(index: usize, frame: &mut Frame, root: u64) -> Trap {
    // SAFETY: Caller guarantees CPU identity and exclusive ownership.
    unsafe { resume(Some(index), frame, root) }
}

unsafe fn resume(index: Option<usize>, frame: &mut Frame, root: u64) -> Trap {
    #[cfg(target_arch = "x86_64")]
    if !machine::prepare_user(frame) {
        return Trap::Exception {
            cause: 13,
            value: frame.pc,
        };
    }
    if index.is_some() {
        crate::smp::ipi::enter();
    }
    // SAFETY: The caller guarantees stable translations and exclusive CPU
    // ownership. The aligned frame is exclusively borrowed until the assembly
    // restores kernel translations, exception vectors and stack.
    let Syndrome { cause, value } = unsafe { glenda_task_run(frame, root) };
    if index.is_some() {
        crate::smp::ipi::leave();
    }
    #[cfg(target_arch = "riscv64")]
    {
        frame.tls = frame.regs[4];
        frame.flags = 0;
    }
    #[cfg(target_arch = "loongarch64")]
    {
        frame.tls = frame.regs[2];
        frame.flags = 0;
        if cause == 11 {
            frame.pc = frame.pc.wrapping_add(4);
            return Trap::Syscall;
        }
        if matches!(cause, 1..=7) {
            return Trap::Fault {
                address: value,
                write: matches!(cause, 2 | 4),
                execute: matches!(cause, 3 | 6),
            };
        }
    }
    if index.is_some_and(|i| crate::smp::ipi::interrupted(i, cause)) {
        machine::stop_timer().unwrap_or_else(|error| crate::platform::fail(error));
        return Trap::Timer;
    }
    if cause == machine::TIMER_CAUSE {
        machine::acknowledge_timer().unwrap_or_else(|error| crate::platform::fail(error));
        return Trap::Timer;
    }
    #[cfg(target_arch = "riscv64")]
    {
        if cause == 8 {
            frame.pc = frame.pc.wrapping_add(4);
            return Trap::Syscall;
        }
        if matches!(cause, 1 | 5 | 7 | 12 | 13 | 15) {
            return Trap::Fault {
                address: value,
                write: matches!(cause, 7 | 15),
                execute: matches!(cause, 1 | 12),
            };
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        let class = (cause >> 26) & 63;
        if class == 0x15 && cause & 0xffff == 0 {
            return Trap::Syscall;
        }
        if matches!(class, 0x20 | 0x24) && cause & (1 << 10) == 0 {
            return Trap::Fault {
                address: value,
                write: class == 0x24 && cause & 64 != 0,
                execute: class == 0x20,
            };
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        if cause == machine::SYSCALL {
            return Trap::Syscall;
        }
        if cause & 0xff == 14 {
            return Trap::Fault {
                address: value,
                write: cause & (2 << 8) != 0,
                execute: cause & (16 << 8) != 0,
            };
        }
    }
    Trap::Exception { cause, value }
}

// SAFETY: The only entry is the private C ABI above. Both routines retain
// the return address on a privileged stack and select user mode locally.
#[cfg(target_arch = "aarch64")]
global_asm!(
    include_str!("tasks/aarch64.S"),
    pc = const offset_of!(Frame, pc),
    tls = const offset_of!(Frame, tls),
    flags = const offset_of!(Frame, flags),
    fpcr = const offset_of!(Frame, fpcr),
    fpsr = const offset_of!(Frame, fpsr),
    fp = const offset_of!(Frame, fp),
);

#[cfg(target_arch = "riscv64")]
global_asm!(
    include_str!("tasks/riscv64.S"),
    pc = const offset_of!(Frame, pc),
    fcsr = const offset_of!(Frame, fcsr),
    fp = const offset_of!(Frame, fp),
);

#[cfg(target_arch = "x86_64")]
global_asm!(
    include_str!("tasks/x86_64.S"),
    kernel_cr3 = const machine::KERNEL_CR3,
    user_sp = const machine::USER_SYSCALL_SP,
    rsp0 = const machine::RSP0,
    pc = const offset_of!(Frame, pc),
    tls = const offset_of!(Frame, tls),
    gs = const offset_of!(Frame, gs),
    flags = const offset_of!(Frame, flags),
    fp = const offset_of!(Frame, xstate),
);

#[cfg(target_arch = "x86_64")]
pub(crate) unsafe fn fixture_run(frame: &mut Frame, root: u64) -> u64 {
    // SAFETY: The caller supplies a pinned native test fixture.
    unsafe { glenda_task_run(frame, root).cause }
}

#[cfg(target_arch = "loongarch64")]
global_asm!(include_str!("tasks/loongarch64.S"),pc=const offset_of!(Frame,pc),fp=const offset_of!(Frame,fp),fcsr=const offset_of!(Frame,fcsr),fcc=const offset_of!(Frame,fcc),lasx=const offset_of!(Frame,lasx));
