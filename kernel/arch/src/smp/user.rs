//! Resident user execution. The boot CPU alone services Linux operations
//! and changes mappings. Secondaries return their private copy of one
//! frame after switching back to the kernel root.
use super::{
    LAYOUT, Layout, fail, machine,
    permit::{Cursor, Owners, Permit},
};
use crate::tasks::{self, Frame, Trap};
use core::sync::atomic::{
    AtomicBool, AtomicU8,
    Ordering::{Acquire, Release},
};
use spin::Mutex;

pub(crate) const PEERS: usize = 7;
const IDLE: u8 = 0;
const RUN: u8 = 1;
const DONE: u8 = 2;
const STOP: u8 = 3;
static RESIDENT: AtomicBool = AtomicBool::new(false);
static OWNERS: Mutex<Owners> = Mutex::new(Owners::new());
static LANES: [Lane; PEERS] = [const { Lane::new() }; PEERS];

#[repr(align(64))]
struct Lane {
    state: AtomicU8,
    job: Mutex<Option<Job>>,
}
impl Lane {
    const fn new() -> Self {
        Self {
            state: AtomicU8::new(IDLE),
            job: Mutex::new(None),
        }
    }
}
struct Job {
    grant: Permit,
    frame: Frame,
    result: Result<Sample, &'static str>,
}

#[derive(Clone, Copy)]
pub(crate) struct Sample {
    pub trap: Trap,
    pub start: u64,
    pub end: u64,
}

fn execute(
    cursor: &mut Cursor,
    index: usize,
    layout: &Layout,
    job: &mut Job,
) -> Result<Sample, &'static str> {
    let grant = job.grant;
    cursor.admit(index, grant)?;
    if machine::root() != layout.root {
        return Err("AP kernel root");
    }
    #[cfg(target_arch = "aarch64")]
    super::arm::prepare(layout);
    // Same counter and absolute deadline as the dispatch CPU. A late
    // wake programs an immediately due interrupt, never a new quantum.
    machine::arm_timer(grant.deadline)?;
    #[cfg(target_arch = "riscv64")]
    super::rv::enter(grant.root);
    #[cfg(target_arch = "loongarch64")]
    machine::publish_user(grant.root);
    let start = machine::ticks();
    // SAFETY: Coordinator owns this thread exclusively until receipt, holds
    // the common root stable and never runs its copy. Only this CPU uses
    // this stack, frame, local timer and FP state.
    let trap = unsafe { tasks::run(&mut job.frame, grant.root) };
    let end = machine::ticks();
    #[cfg(target_arch = "riscv64")]
    super::rv::leave(layout.root);
    #[cfg(target_arch = "loongarch64")]
    machine::retire_user(layout.root, layout.low);
    if machine::root() != layout.root {
        fail("AP returned under user root")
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
    Ok(Sample { trap, start, end })
}

#[cfg(target_arch = "aarch64")]
pub(super) fn selected(index: usize, layout: &Layout) -> bool {
    RESIDENT.load(Acquire)
        && layout
            .boot
            .cpus()
            .filter(|c| c.flags == 2)
            .take(PEERS)
            .any(|c| c.index as usize == index)
}

pub(super) fn serve(index: usize, layout: &Layout) {
    if !RESIDENT.load(Acquire) {
        return;
    }
    let Some(i) = layout
        .boot
        .cpus()
        .filter(|c| c.flags == 2)
        .take(PEERS)
        .position(|c| c.index as usize == index)
    else {
        return;
    };
    let lane = &LANES[i];
    let mut cursor = Cursor::default();
    #[cfg(target_arch = "riscv64")]
    super::rv::initialize(index, layout).unwrap_or_else(|e| fail(e));
    #[cfg(target_arch = "loongarch64")]
    super::la::initialize(layout).unwrap_or_else(|e| fail(e));
    #[cfg(target_arch = "x86_64")]
    machine::init_user_cpu(index, &layout.boot).unwrap_or_else(|e| fail(e));
    loop {
        match lane.state.load(Acquire) {
            STOP => {
                #[cfg(target_arch = "loongarch64")]
                {
                    super::la::stop(layout).unwrap_or_else(|e| fail(e));
                    lane.state.store(IDLE, Release);
                }
                return;
            }
            RUN => {
                let mut job = lane
                    .job
                    .lock()
                    .take()
                    .unwrap_or_else(|| fail("AP missing decision"));
                job.result = execute(&mut cursor, index, layout, &mut job);
                *lane.job.lock() = Some(job);
                lane.state.store(DONE, Release);
            }
            #[cfg(target_arch = "aarch64")]
            _ => super::arm::idle(),
            #[cfg(target_arch = "loongarch64")]
            _ => super::la::idle(layout).unwrap_or_else(|e| fail(e)),
            #[cfg(target_arch = "riscv64")]
            _ => {
                let wake = machine::ticks() + layout.boot.clock_hz() / 1000;
                super::rv::idle(wake).unwrap_or_else(|e| fail(e));
            }
            #[cfg(target_arch = "x86_64")]
            _ => {
                // A missed publication is observed at the next local tick.
                // No device IRQ or BSP timer is borrowed for idle wakeup.
                let wake = machine::ticks() + layout.boot.clock_hz() / 1000;
                machine::wait_until_timer(wake).unwrap_or_else(|e| fail(e));
                machine::retire_boot_irq().unwrap_or_else(|e| fail(e));
            }
        }
    }
}

pub(crate) fn start() {
    #[cfg(target_arch = "aarch64")]
    if machine::at_el2() {
        return super::start();
    }
    RESIDENT.store(true, Release);
    super::start()
}

pub(crate) fn peers() -> usize {
    if !RESIDENT.load(Acquire) {
        return 0;
    }
    LAYOUT.get().map_or(0, |layout| {
        layout
            .boot
            .cpus()
            .filter(|c| c.flags == 2)
            .take(PEERS)
            .count()
    })
}

pub(crate) fn stop() {
    for lane in &LANES[..peers()] {
        lane.state.store(STOP, Release);
    }
    #[cfg(target_arch = "aarch64")]
    super::arm::notify();
    #[cfg(target_arch = "loongarch64")]
    if let Some(layout) = LAYOUT.get() {
        let start = machine::ticks();
        for lane in &LANES[..peers()] {
            while lane.state.load(Acquire) != IDLE {
                if machine::ticks().wrapping_sub(start) > layout.boot.clock_hz().saturating_mul(5) {
                    fail("AP retirement timeout")
                }
                core::hint::spin_loop();
            }
        }
        super::log(format_args!("GLENDA:AP_PARK peers={}", peers()));
    }
}

pub(crate) struct Ticket {
    lane: usize,
    issued: Permit,
}
impl Ticket {
    pub fn issue(
        lane: usize,
        slot: usize,
        tid: u64,
        root: u64,
        deadline: u64,
        frame: &Frame,
    ) -> Result<Self, &'static str> {
        let layout = LAYOUT.get().ok_or("no secondary layout")?;
        let cpu = layout
            .boot
            .cpus()
            .filter(|c| c.flags == 2)
            .nth(lane)
            .ok_or("missing user CPU")?
            .index as usize;
        let target = LANES.get(lane).ok_or("unknown user CPU")?;
        if target.state.load(Acquire) != IDLE {
            return Err("busy user CPU");
        }
        let issued = OWNERS.lock().issue(slot, tid, root, cpu, deadline)?;
        *target.job.lock() = Some(Job {
            grant: issued,
            frame: *frame,
            result: Err("missing execution"),
        });
        Ok(Self { lane, issued })
    }
    pub fn publish(&self) {
        LANES[self.lane].state.store(RUN, Release);
        #[cfg(target_arch = "aarch64")]
        super::arm::notify();
    }
    pub fn slot(&self) -> usize {
        self.issued.slot
    }
    pub fn cpu(&self) -> usize {
        self.issued.cpu
    }
    pub fn tid(&self) -> u64 {
        self.issued.tid
    }
    pub fn collect(self, frame: &mut Frame) -> Result<Sample, &'static str> {
        let target = &LANES[self.lane];
        let begin = machine::ticks();
        while target.state.load(Acquire) != DONE {
            // A timeout cannot authorize reusing the root or detached frame.
            if machine::ticks().wrapping_sub(begin)
                > LAYOUT.get().unwrap().boot.clock_hz().saturating_mul(5)
            {
                fail("AP user return timeout");
            }
            core::hint::spin_loop();
        }
        let job = target.job.lock().take().ok_or("missing AP result")?;
        OWNERS.lock().collect(self.issued, job.grant)?;
        *frame = job.frame;
        target.state.store(IDLE, Release);
        job.result
    }
}
