//! EL1-only secondary entry for resident Linux. The boot CPU can retain
//! PAN-protected ASID 1. A secondary never installs that persistent ASID.
//! Its task vector uses ASID 0 transiently and detaches and invalidates it
//! before handing a frame back to the owner.
use super::{Layout, fail, machine};
use core::arch::asm;

unsafe extern "C" {
    fn glenda_aarch64_vectors_vector();
}

fn verify(layout: &Layout) {
    let (ttbr, vbar, daif, el): (u64, u64, u64, u64);
    // SAFETY: Local register snapshots while all exceptions are masked.
    unsafe {
        asm!("mrs {}, ttbr0_el1","mrs {}, vbar_el1","mrs {}, daif","mrs {}, CurrentEL",
            out(reg) ttbr,out(reg) vbar,out(reg) daif,out(reg) el,options(nostack));
    }
    if el != 4
        || ttbr != layout.low
        || vbar != glenda_aarch64_vectors_vector as *const () as u64
        || daif & 0x3c0 != 0x3c0
    {
        fail("EL1 peer translation or vector state")
    }
}

pub(super) fn initialize(layout: &Layout, hwid: u64) {
    verify(layout);
    // Called before QUIESCENT so redistributor discovery cannot overlap
    // another secondary's MMIO setup.
    machine::setup_secondary_timer(&layout.boot, hwid).unwrap_or_else(|e| fail(e));
}

pub(super) fn prepare(layout: &Layout) {
    verify(layout);
    // SAFETY: The publisher cleaned executable lines to PoU before giving
    // up ownership. Its local IC IALLU does not cover this PE's I-cache.
    unsafe { asm!("dsb ish", "ic iallu", "dsb ish", "isb", options(nostack)) }
}

pub(super) fn retire(layout: &Layout) {
    // glenda_task_run has restored TTBR0, completed TLBI ASIDE1 for ASID 0,
    // DSB ISH, ISB and reinstated the original VBAR before returning.
    verify(layout);
    // SAFETY: Stop_timer has disabled the level source. Complete its
    // effect and order user writes before publishing the completion.
    unsafe { asm!("dsb sy", "isb", options(nostack)) }
}

pub(super) fn notify() {
    // SAFETY: Release-published work must be visible before the event.
    unsafe { asm!("dsb ish", "sev", options(nostack)) }
}
pub(super) fn idle() {
    // SAFETY: Both RUN and STOP set the event. A spurious wake rechecks
    // the lane with Acquire and never implies an execution permit.
    unsafe { asm!("wfe", options(nostack)) }
}
