use super::{Result, machine};
use core::{
    arch::{asm, global_asm},
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) const VECTOR: u8 = 0xe2;
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
// Only the serialized target can receive this MSI. Preserve all registers
// and leave EOI to the owner after IRET restores the masked wait loop.
global_asm!(
    ".pushsection .text",
    ".global glenda_block_vector",
    ".hidden glenda_block_vector",
    "glenda_block_vector:",
    "mov byte ptr [rip + {flag}],1",
    "iretq",
    ".popsection",
    flag=sym INTERRUPTED
);
unsafe extern "C" {
    pub(crate) fn glenda_block_vector();
}

pub(super) fn quiet() -> bool {
    machine::block_quiet(VECTOR) && !INTERRUPTED.load(Ordering::Acquire)
}
pub(super) fn wait(deadline: u64) -> Result<u64> {
    let mut sleeps = 0;
    while !INTERRUPTED.swap(false, Ordering::Acquire) {
        if machine::ticks() >= deadline {
            return Err("block MSI-X timeout");
        }
        machine::arm_timer(deadline)?;
        // SAFETY: no live budget, the private root contains the IDT and kernel
        // stack. Timer and IPI wakes never authorize a descriptor collection.
        unsafe { asm!("sti", "hlt", "cli") }
        sleeps += 1;
    }
    machine::block_eoi(VECTOR)?;
    machine::stop_timer()?;
    machine::retire_boot_irq()?;
    Ok(sleeps)
}
