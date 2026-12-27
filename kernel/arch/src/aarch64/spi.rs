//! Exclusive boot SPI after the first budget has retired. The local IRQ
//! vector acknowledges the device and deactivates the interrupt. Publication
//! is bounded by a masked-IRQ handoff on the selected CPU.
use arm_gic::{
    UniqueMmioPointer,
    gicv3::{GicDistributor, registers::Gicd},
};
use core::{
    arch::asm,
    ptr::NonNull,
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
};
use glenda_boot_options::hardware::{Inventory, MMIO};
use glenda_interrupt::spi;

type Result<T> = core::result::Result<T, &'static str>;
pub(super) static READY: AtomicBool = AtomicBool::new(false);
pub(super) const DIST: u64 = crate::platform::BASE + 0x7200_0000;

struct Event {
    endpoint: spi::Endpoint,
    address: u64,
    owner: u64,
}

// Boot entropy is acquired once. The endpoint is only reachable while
// ACTIVE is set, before reset and before releasing the device mappings.
static EVENT: spin::Once<Event> = spin::Once::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static COMPLETION: AtomicU8 = AtomicU8::new(0);

pub(crate) struct Route {
    _binding: spi::Route<'static>,
}

#[unsafe(no_mangle)]
extern "C" fn glenda_arm_local_irq() {
    if ACTIVE.load(Ordering::Acquire) && handle() {
        return;
    }
    crate::preempt::glenda_budget_irq();
}

#[cold]
fn handle() -> bool {
    let Some(event) = EVENT.get() else {
        return false;
    };
    let affinity: u64;
    // SAFETY: The handler runs at EL1 with IRQs masked.
    unsafe { asm!("mrs {}, mpidr_el1", out(reg)affinity, options(nostack)) }
    if affinity & 0xff00ffffff != event.owner {
        return false;
    }
    let delivered = event.endpoint.service(|| {
        // SAFETY: ACTIVE is true only while the caller owns this verified
        // MMIO window. ACK is ordered before the GIC deactivation.
        unsafe {
            let status = ((event.address + 0x60) as *const u32).read_volatile() & 3;
            if status != 0 {
                ((event.address + 0x64) as *mut u32).write_volatile(status)
            }
            if status & 1 == 0 {
                return Err("RNG IRQ without queue status");
            }
        }
        Ok(true)
    });
    let state = match delivered {
        Ok(false) => return false,
        Ok(true) => 1,
        Err(_) => 2,
    };
    COMPLETION.store(state, Ordering::Release);
    true
}

pub(crate) fn install(hw: &Inventory, mpidr: u64) -> Result<Option<Route>> {
    if super::at_el2() {
        return Ok(None);
    }
    let Some(rng) = hw.devices[2] else {
        return Ok(None);
    };
    if rng.irq == 0 {
        return Ok(None);
    }
    hw.check()?;
    if rng.id != 4
        || rng.transport != MMIO
        || rng.regions[0].bytes < 0x68
        || hw.devices[..2].iter().flatten().any(|d| d.irq == rng.irq)
    {
        return Err("invalid RNG SPI binding");
    }
    let daif: u64;
    let affinity: u64;
    // SAFETY: Read the interrupt mask and identity of the current PE.
    unsafe {
        asm!("mrs {}, daif","mrs {}, mpidr_el1",out(reg)daif,out(reg)affinity,options(nostack))
    }
    if daif & 128 == 0 || affinity & 0xff00ffffff != mpidr || !READY.swap(false, Ordering::AcqRel) {
        return Err("GIC not available for RNG");
    }
    // SAFETY: GIC setup has returned on every online CPU. During this
    // transfer only the boot CPU accesses the distributor. Secondary timers
    // are local to their redistributors and CPU interfaces.
    let registers = unsafe { UniqueMmioPointer::new(NonNull::new(DIST as *mut Gicd).unwrap()) };
    let route = spi::Route::bind(GicDistributor::new(registers), rng.irq, mpidr)?;
    EVENT.call_once(|| Event {
        endpoint: route.endpoint(),
        address: rng.regions[0].va,
        owner: mpidr,
    });
    Ok(Some(Route { _binding: route }))
}

impl Route {
    pub(crate) fn receive(&mut self, hz: u64) -> Result<bool> {
        // The queue has been kicked with local IRQs masked. Do not depend on
        // an unbounded WFI. Pending SPI delivery enters the normal IRQ vector.
        let start = super::ticks();
        COMPLETION.store(0, Ordering::Relaxed);
        ACTIVE.store(true, Ordering::Release);
        super::enable_preemption();
        while COMPLETION.load(Ordering::Acquire) == 0
            && super::ticks().wrapping_sub(start) < hz.div_ceil(10)
        {
            core::hint::spin_loop()
        }
        super::disable_preemption();
        ACTIVE.store(false, Ordering::Release);
        match COMPLETION.load(Ordering::Acquire) {
            1 => Ok(true),
            0 => Ok(false),
            _ => Err("RNG interrupt acknowledgement"),
        }
    }
}
