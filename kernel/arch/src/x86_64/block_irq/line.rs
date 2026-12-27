use super::{Plan, Resources, Result, machine};
use core::{
    arch::{asm, global_asm},
    sync::atomic::{AtomicBool, Ordering},
};
use glenda_interrupt::msix::{Registers, Route};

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

pub(super) struct Line<'a> {
    route: Route<&'a Resources>,
    saved: [u32; 4],
}
fn get(c: u64, offset: u64) -> u16 {
    // SAFETY: validated, naturally aligned common configuration words.
    unsafe { ((c + offset) as *const u16).read_volatile() }
}
fn assign(c: u64, value: u16) -> u16 {
    // SAFETY: common configuration offset 26 is queue_msix_vector.
    unsafe { ((c + 26) as *mut u16).write_volatile(value) }
    get(c, 26)
}
pub(super) fn bind(p: &Plan) -> Result<Line<'_>> {
    let c = p.common;
    let regs = &p.regs;
    if !machine::block_quiet(VECTOR)
        || INTERRUPTED.load(Ordering::Acquire)
        || get(c, 22) != 0
        || get(c, 28) != 1
        || get(c, 26) != 0xffff
        || get(c, 16) != 0xffff
    {
        return Err("block queue busy");
    }
    let saved = core::array::from_fn(|i| regs.entry(0, i as u8));
    let mut route = Route::prepare(regs, &regs.cap, 0, p.message)?;
    route.unmask(assign(c, 0))?;
    Ok(Line { route, saved })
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
impl Line<'_> {
    pub(super) fn drain(mut self, p: &Plan) -> Result<()> {
        self.route.mask()?;
        if get(p.common, 22) != 0 || assign(p.common, 0xffff) != 0xffff {
            return Err("block vector release");
        }
        drop(self.route);
        let regs = &p.regs;
        if !machine::block_quiet(VECTOR)
            || regs.control() != regs.cap.control
            || (0..4).any(|i| regs.entry(0, i) != self.saved[i as usize])
            || (0..regs.cap.vectors).any(|i| regs.pending(i))
            || INTERRUPTED.load(Ordering::Acquire)
        {
            return Err("block MSI-X retirement");
        }
        Ok(())
    }
}
