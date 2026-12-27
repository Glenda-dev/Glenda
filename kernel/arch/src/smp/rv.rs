//! Hart-local supervisor context for parallel Linux threads. Only the
//! dispatch hart caches its active user root between calls.
use super::{Layout, machine};
use core::arch::asm;

const SUM: u64 = 1 << 18;
const FS: u64 = 3 << 13;
const SIE: u64 = 1 << 1;

pub(super) fn initialize(index: usize, layout: &Layout) -> Result<(), &'static str> {
    if !layout.boot.cpus().nth(index).is_some_and(|c| c.flags == 2)
        || machine::root() != layout.root
        || !machine::verify(&layout.boot)
    {
        return Err("secondary hart state");
    }
    // SAFETY: The kernel uses the integer ABI. User FP state is restored
    // by glenda_task_run after enabling FS. SIE and SUM remain clear.
    unsafe {
        asm!("csrw sscratch, zero", "csrc sstatus, {}", in(reg) SUM | FS, options(nostack));
    }
    machine::setup_timer(&layout.boot)?;
    machine::stop_timer()?;
    retired()
}

pub(super) fn retired() -> Result<(), &'static str> {
    let (status, scratch, enabled, vector, expected): (u64, u64, u64, u64, u64);
    // SAFETY: Read this hart's S-mode CSR state with SIE masked. Neither
    // the user stack pointer nor the user exception vector may remain live.
    unsafe {
        asm!(
            "csrr {}, sstatus", "csrr {}, sscratch", "csrr {}, sie", "csrr {}, stvec",
            "lla {}, glenda_riscv64_fault_vector",
            out(reg) status, out(reg) scratch, out(reg) enabled,
            out(reg) vector, out(reg) expected, options(nostack)
        );
    }
    if status & (SUM | FS | SIE) != 0 || scratch != 0 || enabled != 0 || vector != expected {
        return Err("secondary supervisor context");
    }
    Ok(())
}

pub(super) fn enter(root: u64) {
    // The acquire on RUN follows any page-table and code writes by the
    // dispatcher. ASID 0 must be retired locally even for the same root.
    machine::publish_user(root);
    // RV64 FENCE.I synchronizes this entire hart irrespective of range.
    machine::publish_code(0, 0);
}

pub(super) fn leave(kernel: u64) {
    // This full local SFENCE.VMA precedes the release publication of DONE.
    machine::retire_user(kernel, 0);
}

pub(super) fn idle(wake: u64) -> Result<(), &'static str> {
    // WFI need not wake on a shared-memory publication. Keep SIE clear and
    // enable only the hart's own STIE, then retire the wake before any job.
    machine::arm_timer(wake)?;
    machine::wait_until_timer(wake)?;
    retired()
}
