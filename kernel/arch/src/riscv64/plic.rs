//! Temporary exclusive boot RNG route. Queue ownership, completion checks
//! and DMA retirement remain with sources. No interrupt enters a guest.
use core::arch::asm;
use glenda_boot_options::hardware::{Inventory, MMIO, Plic};
use glenda_interrupt::plic::{self, Registers};

type Result<T> = core::result::Result<T, &'static str>;
struct Controller(Plic);
fn read(addr: u64) -> u32 {
    // SAFETY: Private helpers only access aligned words within the checked
    // boot inventory. The temporary route is dropped before changing roots.
    unsafe { (addr as *const u32).read_volatile() }
}
fn write(addr: u64, value: u32) {
    // SAFETY: As for read. The boot hart exclusively owns the selected route.
    unsafe { (addr as *mut u32).write_volatile(value) }
}
impl Registers for Controller {
    fn priority(&self, id: u32) -> u32 {
        read(self.0.priority.va + 4 * u64::from(id))
    }
    fn set_priority(&self, id: u32, v: u32) {
        write(self.0.priority.va + 4 * u64::from(id), v)
    }
    fn enable(&self, w: u32) -> u32 {
        read(self.0.enable.va + 4 * u64::from(w))
    }
    fn set_enable(&self, w: u32, v: u32) {
        write(self.0.enable.va + 4 * u64::from(w), v)
    }
    fn threshold(&self) -> u32 {
        read(self.0.context.va)
    }
    fn set_threshold(&self, v: u32) {
        write(self.0.context.va, v)
    }
    fn claim(&self) -> u32 {
        read(self.0.context.va + 4)
    }
    fn complete(&self, id: u32) {
        write(self.0.context.va + 4, id)
    }
    fn fence(&self) {
        // SAFETY: Order all PLIC and transport MMIO on this hart.
        unsafe { asm!("fence iorw, iorw", options(nostack)) }
    }
}

pub(crate) struct Route {
    route: plic::Route<Controller>,
    rng: u64,
}

pub(crate) fn install(hw: &Inventory, hart: u64) -> Result<Option<Route>> {
    let (Some(p), Some(rng)) = (hw.plic, hw.devices[2]) else {
        return Ok(None);
    };
    if rng.irq == 0 || rng.transport != MMIO {
        return Ok(None);
    }
    hw.check()?;
    if p.hart != hart || rng.id != 4 || rng.regions[0].bytes < 0x68 {
        return Err("invalid RNG interrupt binding");
    }
    if hw.devices[..2].iter().flatten().any(|d| d.irq == rng.irq) {
        return Err("shared RNG interrupt");
    }
    let enabled: u64;
    // SAFETY: The boot hart runs in supervisor mode with interrupts masked.
    unsafe { asm!("csrr {}, sstatus",out(reg)enabled,options(nostack)) }
    if enabled & 2 != 0 {
        return Err("interrupts enabled during PLIC setup");
    }
    Ok(Some(Route {
        route: plic::Route::bind(Controller(p), p.ndev, rng.irq)?,
        rng: rng.regions[0].va,
    }))
}

// Deliver an already pending supervisor external interrupt through a
// one-shot vector. The hard handler masks delivery and records only the
// cause. The driver performs claim and completion back on its own stack.
fn external() -> bool {
    let cause: u64;
    // SAFETY: SIE is clear on entry and SEIE is the only enabled source
    // inside this register-only window. Preserve trap state before returning.
    unsafe {
        asm!(
            "csrr t0, sstatus",
            "csrr t1, stvec",
            "csrr t2, sie",
            "csrr t3, sepc",
            "csrr t4, scause",
            "csrr t5, stval",
            "li t6, 512",
            "csrw sie, t6",
            "lla t6, 2f",
            "csrw stvec, t6",
            "li t6, 0",
            "csrsi sstatus, 2",
            "nop",
            "csrci sstatus, 2",
            "j 3f",
            ".balign 4",
            "2:",
            "csrr t6, scause",
            "bltz t6, 4f",
            "j glenda_riscv64_fault_vector",
            "4:",
            "csrw sie, zero",
            "sret",
            "3:",
            "csrw stvec, t1",
            "csrw sie, t2",
            "csrw sepc, t3",
            "csrw scause, t4",
            "csrw stval, t5",
            "csrw sstatus, t0",
            out("t0")_,out("t1")_,out("t2")_,out("t3")_,out("t4")_,out("t5")_,out("t6")cause,
            options(nostack));
    }
    cause == ((1 << 63) | 9)
}
impl Route {
    pub(crate) fn receive(&mut self, _hz: u64) -> Result<bool> {
        let rng = self.rng;
        for _ in 0..4096 {
            let sip: u64;
            // SAFETY: Read only the supervisor interrupt-pending CSR.
            unsafe { asm!("csrr {}, sip",out(reg)sip,options(nostack)) }
            if sip & 512 != 0 {
                if !external() {
                    return Ok(false);
                }
                return self.route.service(|| {
                    let status = read(rng + 0x60) & 3;
                    if status != 0 {
                        write(rng + 0x64, status)
                    }
                    Ok(status & 1 != 0)
                });
            }
            core::hint::spin_loop();
        }
        Ok(false)
    }
}
