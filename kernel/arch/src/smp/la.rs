//! PGDH keeps the AP stack and kernel mapped for the entire dispatch.
//! PGDL is private to this CPU and must be retired before publishing DONE.
use super::{
    Layout,
    machine::{self, csr},
};
use core::arch::asm;

pub(super) fn initialize(layout: &Layout) -> Result<(), &'static str> {
    // SAFETY: PLV0 with interrupts masked. No live FP or user stack state.
    unsafe { asm!("csrwr $zero,2", "csrwr $zero,0x30", options(nostack)) }
    machine::setup_timer(&layout.boot)?;
    retired(layout)
}

pub(super) fn retired(layout: &Layout) -> Result<(), &'static str> {
    unsafe extern "C" {
        fn glenda_fault_vector();
    }
    if csr::<0>() & 31 != 16
        || csr::<2>() != 0
        || csr::<4>() != 1 << 11
        || csr::<5>() & (1 << 11) != 0
        || csr::<0x41>() & 1 != 0
        || csr::<0x30>() != 0
        || csr::<0xc>() != glenda_fault_vector as *const () as u64
        || csr::<0x19>() != layout.low
        || machine::root() != layout.root
    {
        return Err("secondary PLV0 context");
    }
    Ok(())
}

pub(super) fn idle(layout: &Layout) -> Result<(), &'static str> {
    let wake = machine::ticks() + layout.boot.clock_hz() / 1000;
    machine::arm_timer(wake)?;
    machine::wait_until_timer(wake)?;
    retired(layout)
}

pub(super) fn stop(layout: &Layout) -> Result<(), &'static str> {
    retired(layout)?;
    // SAFETY: No permit or pending timer. Mask timer wakeups before parking.
    unsafe { asm!("csrwr $zero,4", "dbar 0", options(nostack)) }
    Ok(())
}
