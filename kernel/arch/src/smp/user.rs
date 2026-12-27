//! Bridge the architecture startup path to a single scheduler entry.
//! A CPU's boot role only affects its one-time hardware initialization.
#[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
use super::machine;
use super::{BootInfo, Layout, MAX_CPUS, fail};
use crate::resident::parallel;
use core::sync::atomic::{
    AtomicBool,
    Ordering::{Acquire, Release},
};
use spin::Once;

pub(crate) struct Topology {
    pub ids: [usize; MAX_CPUS],
    pub count: usize,
    pub first: usize,
}
static TOPOLOGY: Once<Topology> = Once::new();
static RESIDENT: AtomicBool = AtomicBool::new(false);

pub(crate) fn start(boot: &BootInfo<'_>) {
    let mut topology = Topology {
        ids: [0; MAX_CPUS],
        count: 0,
        first: MAX_CPUS,
    };
    for cpu in boot.cpus().filter(|c| c.flags & 2 != 0) {
        if cpu.flags == 3 {
            topology.first = cpu.index as usize;
        }
        topology.ids[topology.count] = cpu.index as usize;
        topology.count += 1;
    }
    if topology.count == 0 || topology.first == MAX_CPUS {
        fail("missing initial processor")
    }
    TOPOLOGY.call_once(|| topology);
    RESIDENT.store(true, Release);
    super::start()
}

pub(crate) fn topology() -> &'static Topology {
    TOPOLOGY.get().expect("processor topology unavailable")
}

#[cfg(target_arch = "aarch64")]
pub(super) fn selected(_index: usize, _layout: &Layout) -> bool {
    RESIDENT.load(Acquire)
}

pub(super) fn serve(index: usize, layout: &Layout) {
    if !RESIDENT.load(Acquire) {
        return;
    }
    if crate::machine::root()!=layout.root {
        fail("processor enrollment root mismatch");
    }
    #[cfg(target_arch = "riscv64")]
    super::rv::initialize(index, layout).unwrap_or_else(|e| fail(e));
    #[cfg(target_arch = "loongarch64")]
    super::la::initialize(layout).unwrap_or_else(|e| fail(e));
    #[cfg(target_arch = "x86_64")]
    machine::init_user_cpu(index, &layout.boot).unwrap_or_else(|e| fail(e));

    // The bootstrap vector is still installed on the initiating processor.
    // No scheduling interrupt is directed at it during this interval.
    #[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
    let hz = layout.boot.clock_hz();
    while !parallel::published() {
        #[cfg(target_arch = "aarch64")]
        {
            crate::machine::block_irq::preload::serve(index, &layout.boot, layout.root);
            super::arm::idle();
        }
        #[cfg(target_arch = "riscv64")]
        {
            machine::plic::owner::serve(index, &layout.boot, layout.root);
            super::rv::idle(machine::ticks() + hz / 200).unwrap_or_else(|e| fail(e));
        }
        #[cfg(target_arch = "loongarch64")]
        super::la::idle(layout).unwrap_or_else(|e| fail(e));
        #[cfg(target_arch = "x86_64")]
        {
            machine::wait_until_timer(machine::ticks() + hz / 200).unwrap_or_else(|e| fail(e));
            machine::retire_boot_irq().unwrap_or_else(|e| fail(e));
        }
    }
    parallel::worker(index);
}

pub(crate) fn publish() {
    #[cfg(target_arch = "aarch64")]
    super::arm::notify();
}
