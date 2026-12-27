//! The Native scheduler borrows only the local architecture and permit
//! machinery. The startup exchange never hands a thread to another CPU.
use super::{
    LAYOUT, Layout, MAX_CPUS, Once, fail, machine,
    permit::{Cursor, Owners, Permit},
};
use crate::tasks::{Frame, Trap};
use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, SeqCst},
};

static ENTRY: Once<fn(usize, usize)> = Once::new();
static READY: AtomicUsize = AtomicUsize::new(0);
#[repr(align(128))]
struct Reader(AtomicBool);
static READER: [Reader; MAX_CPUS] = [const { Reader(AtomicBool::new(false)) }; MAX_CPUS];
static SEALED: AtomicBool = AtomicBool::new(false);
pub(crate) fn selected() -> bool {
    ENTRY.get().is_some()
}
pub(crate) fn available() -> bool {
    #[cfg(target_arch = "aarch64")]
    if machine::at_el2() {
        return false;
    }
    LAYOUT.get().is_some()
}

// An application may be launched on a platform with a firmware CPU list
// but no Native SMP entry. Only report CPUs that will join this domain.
pub(crate) fn execution_cpus() -> usize {
    if available() {
        LAYOUT.get().unwrap().boot.cpus().filter(|c| c.flags & 2 != 0).count()
    } else {
        1
    }
}
pub(crate) fn start(entry: fn(usize, usize)) -> ! {
    let l = LAYOUT.get().unwrap();
    ENTRY.call_once(|| entry);
    super::start();
    let me = l.boot.cpus().find(|c| c.flags == 3).unwrap().index as usize;
    join(me, l)
}
pub(super) fn secondary(index: usize, layout: &Layout) -> ! {
    #[cfg(target_arch = "riscv64")]
    super::rv::initialize(index, layout).unwrap_or_else(|e| fail(e));
    #[cfg(target_arch = "x86_64")]
    machine::init_user_cpu(index, &layout.boot).unwrap_or_else(|e| fail(e));
    join(index, layout)
}
fn join(index: usize, l: &Layout) -> ! {
    #[cfg(target_arch = "loongarch64")]
    super::la::initialize(l).unwrap_or_else(|e| fail(e));
    #[cfg(target_arch = "riscv64")]
    {
        // The firmware hart can retain sscratch and enabled floating
        // point across the first subject. Enter the same integer supervisor
        // state on every hart before admitting any user context.
        // SAFETY: The initial subject has retired, SIE is clear, and the
        // kernel has no live floating point registers or scratch frame.
        unsafe {
            core::arch::asm!("csrw sscratch, zero","csrc sstatus, {}",in(reg) (1u64<<18)|(3u64<<13),options(nostack));
        }
        super::rv::retired().unwrap_or_else(|e| fail(e));
    }
    super::online(index).unwrap_or_else(|e| fail(e));
    let count = execution_cpus();
    READY.fetch_add(1, AcqRel);
    let start = machine::ticks();
    while READY.load(Acquire) != count {
        if machine::ticks().wrapping_sub(start) > 10 * l.boot.clock_hz() {
            fail("Native online timeout")
        }
        core::hint::spin_loop();
    }
    ENTRY.get().unwrap()(index, count);
    super::offline(index).unwrap_or_else(|e| fail(e));
    machine::park()
}

// The service lock serializes writers. CPU-local reader flags and the
// closed gate share a sequentially consistent order. A racing reader
// either observes closure or publishes before the writer scans its CPU.
// Readers never enter the service lock until their root has been retired.
pub(crate) struct Lease(usize);
impl Lease {
    // The existing reader still protects the stopped frame. A seal after
    // this check follows the same kick-and-join path as initial admission.
    pub(crate) fn closing(&self) -> bool {
        SEALED.load(SeqCst)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        READER[self.0].0.store(false, SeqCst)
    }
}
pub(crate) fn borrow(cpu: usize) -> Option<Lease> {
    if SEALED.load(Acquire) {
        return None;
    }
    if READER[cpu].0.swap(true, SeqCst) {
        fail("Native duplicate reader")
    }
    let lease = Lease(cpu);
    if SEALED.load(SeqCst) {
        None
    } else {
        Some(lease)
    }
}
pub(crate) fn reopen() {
    SEALED.store(false, SeqCst)
}
// Only a successful first seal writes this cold sample. SERVICE
// serializes the writer and the before/after reads for a visit.
#[repr(align(128))]
struct LastDrain {
    epoch: AtomicU64,
    ticks: AtomicU64,
    targets: AtomicUsize,
}
static LAST_DRAIN: LastDrain = LastDrain {
    epoch: AtomicU64::new(0),
    ticks: AtomicU64::new(0),
    targets: AtomicUsize::new(0),
};
pub(crate) fn drain_epoch() -> u64 {
    LAST_DRAIN.epoch.load(Relaxed)
}
pub(crate) fn drain_sample(before: u64) -> [u64; 3] {
    let epoch = drain_epoch();
    if before == epoch {
        return [0; 3];
    }
    [
        epoch.wrapping_sub(before),
        LAST_DRAIN.ticks.load(Relaxed),
        LAST_DRAIN.targets.load(Relaxed) as u64,
    ]
}
pub(crate) fn drain() {
    if !selected() || SEALED.swap(true, SeqCst) {
        return;
    }
    let l = LAYOUT.get().unwrap();
    let start = machine::ticks();
    let mut targets = 0;
    for (i, r) in READER.iter().enumerate() {
        if r.0.load(SeqCst) {
            targets += 1;
            super::kick(i).unwrap_or_else(|e| fail(e))
        }
    }
    for r in &READER {
        while r.0.load(SeqCst) {
            if machine::ticks().wrapping_sub(start) > 5 * l.boot.clock_hz() {
                fail("Native root drain timeout")
            }
            core::hint::spin_loop();
        }
    }
    LAST_DRAIN
        .ticks
        .store(machine::ticks().saturating_sub(start), Relaxed);
    LAST_DRAIN.targets.store(targets, Relaxed);
    LAST_DRAIN
        .epoch
        .store(drain_epoch().wrapping_add(1), Relaxed);
}
pub(crate) struct Grants(Owners);
pub(crate) struct Grant(Permit);
#[derive(Default)]
pub(crate) struct Local(Cursor);
pub(crate) struct Receipt {
    permit: Permit,
    pub trap: Trap,
    pub start: u64,
    pub end: u64,
    pub kicked: bool,
}
impl Grants {
    pub const fn new() -> Self {
        Self(Owners::new())
    }
    pub fn issue(&mut self, slot: usize, tid: u64, root: u64, cpu: usize, deadline: u64) -> Grant {
        let p = self
            .0
            .issue(slot, tid, root, cpu, deadline)
            .unwrap_or_else(|e| fail(e));
        Grant(p)
    }
    pub fn collect(&mut self, grant: Grant, receipt: &Receipt) {
        self.0
            .collect(grant.0, receipt.permit)
            .unwrap_or_else(|e| fail(e))
    }
}
impl Local {
    pub fn run(
        &mut self,
        lease: &Lease,
        grant: &Grant,
        frame: &mut Frame,
    ) -> Result<Receipt, &'static str> {
        let layout = LAYOUT.get().unwrap();
        let index = lease.0;
        let grant = grant.0;
        self.0.admit(index, grant)?;
        let before = super::kick_counts(index).1;
        if machine::root() != layout.root {
            return Err("Native kernel root");
        }
        #[cfg(target_arch = "aarch64")]
        super::arm::prepare(layout);
        machine::arm_timer(grant.deadline)?;
        #[cfg(target_arch = "riscv64")]
        super::rv::enter(grant.root);
        #[cfg(target_arch = "loongarch64")]
        machine::publish_user(grant.root);
        let start = machine::ticks();
        // SAFETY: The current CPU owns this thread exclusively until receipt, holds
        // the common root stable and never runs its copy. Only this CPU uses
        // this stack, frame, local timer and FP state.
        let trap = unsafe { crate::tasks::run_on(index, frame, grant.root) };
        let end = machine::ticks();
        #[cfg(target_arch = "riscv64")]
        super::rv::leave(layout.root);
        #[cfg(target_arch = "loongarch64")]
        machine::retire_user(layout.root, layout.low);
        if machine::root() != layout.root {
            fail("Native returned under user root")
        }
        machine::stop_timer()?;
        #[cfg(target_arch = "x86_64")]
        machine::retire_boot_irq()?;
        #[cfg(target_arch = "aarch64")]
        super::arm::retire(layout);
        #[cfg(target_arch = "riscv64")]
        super::rv::retired()?;
        #[cfg(target_arch = "loongarch64")]
        super::la::retired(layout)?;

        Ok(Receipt {
            permit: grant,
            trap,
            start,
            end,
            kicked: before != super::kick_counts(index).1,
        })
    }
}
