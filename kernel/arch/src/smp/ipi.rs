//! Directed scheduling interrupts. Delivery may coalesce. The owner must
//! acquire the work queue after each wake, including spurious wakes.
use super::{BootInfo, MAX_CPUS, machine};
#[cfg(not(target_arch = "x86_64"))]
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
type Result = core::result::Result<(), &'static str>;
#[repr(align(64))]
struct Target {
    id: AtomicU64,
    valid: AtomicBool,
    live: AtomicBool,
    sealed: AtomicBool,
    idle: AtomicU64,
    user: AtomicU64,
}
static TARGETS: [Target; MAX_CPUS] = [const {
    Target {
        id: AtomicU64::new(0),
        valid: AtomicBool::new(false),
        live: AtomicBool::new(false),
        sealed: AtomicBool::new(false),
        idle: AtomicU64::new(0),
        user: AtomicU64::new(0),
    }
}; MAX_CPUS];
static HZ: AtomicU64 = AtomicU64::new(0);
pub(super) fn cache(boot: &BootInfo<'_>) {
    HZ.store(boot.clock_hz(), Relaxed);
    for c in boot.cpus().filter(|c| c.flags & 2 != 0) {
        let t = &TARGETS[c.index as usize];
        t.id.store(c.hwid, Relaxed);
        t.valid.store(true, Release);
    }
}
/// Called locally after setting up the controller, with IRQs masked.
fn prepare(index: usize) -> core::result::Result<&'static Target, &'static str> {
    let t = TARGETS
        .get(index)
        .filter(|t| t.valid.load(Acquire))
        .ok_or("invalid IPI CPU")?;
    let id = t.id.load(Relaxed);
    #[cfg(target_arch = "x86_64")]
    if machine::ipi_index() != index {
        return Err("IPI local index");
    }
    #[cfg(target_arch = "aarch64")]
    let affinity: u64;
    #[cfg(target_arch = "aarch64")]
    // SAFETY: MPIDR is readable at EL1.
    unsafe {
        asm!("mrs {}, mpidr_el1",out(reg)affinity,options(nostack))
    };
    #[cfg(target_arch = "aarch64")]
    if id & 0xff >= 16 {
        return Err("SGI Aff0 >= 16 requires unsupported RSS");
    }
    #[cfg(target_arch = "aarch64")]
    if machine::at_el2() || id != affinity & 0xff00ffffff {
        return Err("unsupported SGI affinity");
    }
    #[cfg(target_arch = "loongarch64")]
    if id >= 1024 || machine::csr::<0x20>() & 1023 != id {
        return Err("invalid IOCSR target");
    }
    #[cfg(target_arch = "riscv64")]
    if id == u64::MAX {
        return Err("invalid SBI hart");
    }
    #[cfg(target_arch = "x86_64")]
    if !machine::ipi_valid(id) {
        return Err("IPI destination");
    }
    #[cfg(target_arch = "loongarch64")]
    // SAFETY: Enable action one before publishing the online flag.
    unsafe {
        asm!("iocsrwr.w {}, {}", "dbar 0", in(reg)2u64,in(reg)0x1004u64,options(nostack))
    };
    Ok(t)
}
pub(crate) fn online(index: usize) -> Result {
    let t = prepare(index)?;
    if t.live.swap(true, AcqRel) {
        return Err("IPI already online");
    }
    Ok(())
}
/// The scheduler has stopped new senders and joined outstanding sends.
pub(crate) fn offline(index: usize) -> Result {
    if !TARGETS
        .get(index)
        .is_some_and(|t| t.live.swap(false, AcqRel))
    {
        return Err("IPI offline");
    }
    Ok(())
}
fn active(index: usize) -> core::result::Result<&'static Target, &'static str> {
    TARGETS
        .get(index)
        .filter(|t| t.live.load(Acquire) && !t.sealed.load(Acquire))
        .ok_or("IPI offline")
}
pub(crate) fn kick_counts(index: usize) -> (u64, u64) {
    TARGETS
        .get(index)
        .map_or((0, 0), |t| (t.idle.load(Acquire), t.user.load(Acquire)))
}
/// Success means submission only. The sender must serialize local ICR use.
pub(crate) fn kick(index: usize) -> Result {
    send(active(index)?)
}
fn send(t: &Target) -> Result {
    let id = t.id.load(Relaxed);
    #[cfg(target_arch = "x86_64")]
    return machine::send_kick(id, HZ.load(Relaxed));
    #[cfg(target_arch = "aarch64")]
    {
        let target = ((id >> 32 & 255) << 48)
            | ((id >> 16 & 255) << 32)
            | (1 << 24)
            | ((id >> 8 & 255) << 16)
            | (1 << (id & 15));
        // SAFETY: EL1 Group 1 SGI 1, explicit single-PE target list, RS=0.
        unsafe { asm!("dsb ishst","msr ICC_SGI1R_EL1, {}","isb",in(reg)target,options(nostack)) };
        Ok(())
    }
    #[cfg(target_arch = "riscv64")]
    {
        // SAFETY: Publish stores before invoking SBI on the current hart.
        unsafe { asm!("fence rw,rw", options(nostack)) };
        if !sbi_rt::send_ipi(sbi_rt::HartMask::from_mask_base(1, id as usize)).is_ok() {
            return Err("SBI IPI");
        }
        Ok(())
    }
    #[cfg(target_arch = "loongarch64")]
    {
        // SAFETY: IOCSR blocking send. Action one is distinct from startup.
        unsafe {
            asm!("dbar 0","iocsrwr.w {}, {}","dbar 0",in(reg)(1u64<<31|id<<16|1),in(reg)0x1040u64,options(nostack))
        };
        Ok(())
    }
}
#[cfg(target_arch = "loongarch64")]
fn enable(on: bool) {
    // SAFETY: Only admit the local timer and scheduler IPI in this window.
    unsafe { asm!("csrwr {}, 4",inout(reg)(if on{6144u64}else{2048u64})=>_,options(nostack)) }
}
pub(crate) fn enter() {
    #[cfg(target_arch = "loongarch64")]
    enable(true);
    #[cfg(target_arch = "riscv64")]
    // SAFETY: SIE remains clear until SRET.
    unsafe {
        asm!("csrsi sie, 2", options(nostack))
    }
}
pub(crate) fn leave() {
    #[cfg(target_arch = "loongarch64")]
    enable(false);
    #[cfg(target_arch = "riscv64")]
    // SAFETY: Retire SSIE, retain pending work and timer state.
    unsafe {
        asm!("csrci sie, 2", options(nostack))
    }
}
#[cfg(target_arch = "loongarch64")]
fn pending() -> bool {
    machine::csr::<5>() & (1 << 12) != 0
}
#[cfg(target_arch = "riscv64")]
fn pending() -> bool {
    let sip: u64;
    // SAFETY: Read supervisor pending bits with SIE clear.
    unsafe { asm!("csrr {},sip",out(reg)sip,options(nostack)) };
    sip & 2 != 0
}
#[cfg(not(target_arch = "aarch64"))]
fn complete() {
    #[cfg(target_arch = "x86_64")]
    machine::complete_kick();
    #[cfg(target_arch = "riscv64")]
    // SAFETY: Only clear SSIP.
    unsafe {
        asm!("csrci sip,2", "fence rw,rw", options(nostack))
    };
    #[cfg(target_arch = "loongarch64")]
    // SAFETY: Only clear action one.
    unsafe {
        asm!("iocsrwr.w {}, {}","dbar 0",in(reg)2u64,in(reg)0x100cu64,options(nostack))
    };
}
/// True if the interrupt was consumed and the scheduler must regain control.
pub(crate) fn interrupted(index: usize, cause: u64) -> bool {
    #[cfg(target_arch = "x86_64")]
    let yes = cause == 33;
    #[cfg(target_arch = "riscv64")]
    let yes = cause == ((1 << 63) | 1);
    #[cfg(target_arch = "loongarch64")]
    let yes = cause == machine::TIMER_CAUSE && pending();
    #[cfg(target_arch = "aarch64")]
    let yes = {
        if cause != machine::TIMER_CAUSE {
            return false;
        }
        // Both timer and SGI return the same scheduling boundary.
        if !machine::acknowledge_local_irq().unwrap_or_else(|e| super::fail(e)) {
            return true;
        }
        true
    };
    if yes {
        #[cfg(not(target_arch = "aarch64"))]
        complete();
        TARGETS[index].user.fetch_add(1, Release);
    }
    yes
}
#[cfg(target_arch = "x86_64")]
pub(crate) fn kernel_kick(index: usize) {
    complete();
    TARGETS[index].idle.fetch_add(1, Release);
}
/// Wait once with no local deadline. The caller has masked IRQs, retired
/// its timer and published its sleeper state. Always recheck the queue.
pub(crate) fn wait_notification(index: usize) -> Result {
    wait_irq(active(index)?)
}

pub(crate) fn idle(index: usize, deadline: u64) -> Result {
    let t = active(index)?;
    if machine::ticks() >= deadline {
        return Ok(());
    }
    machine::arm_timer(deadline)?;
    wait_irq(t)?;
    machine::stop_timer()?;
    #[cfg(target_arch = "x86_64")]
    machine::retire_boot_irq()?;
    Ok(())
}

// Interrupts are masked on entry and on return. Only ordinary idle has
// a deadline. A control wait never programs the hardware timer.
fn wait_irq(t: &Target) -> Result {
    enter();
    #[cfg(target_arch = "x86_64")]
    {
        let _ = t;
        // SAFETY: Local IDT contains distinct interrupt gates for timer and kick.
        unsafe { core::arch::asm!("sti", "hlt", "cli", options(nostack)) };
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        // SAFETY: Global IRQ masking remains set. Local interrupt enables wake
        // the core even when an interrupt arrives just before the wait.
        unsafe {
            #[cfg(target_arch = "aarch64")]
            asm!("dsb sy", "wfi", options(nostack));
            #[cfg(target_arch = "riscv64")]
            asm!("wfi", options(nostack));
            #[cfg(target_arch = "loongarch64")]
            asm!("idle 0", options(nostack));
        }
        #[cfg(target_arch = "aarch64")]
        let ipi = machine::local_irq_pending() && machine::acknowledge_local_irq()?;
        #[cfg(not(target_arch = "aarch64"))]
        let ipi = pending();
        if ipi {
            #[cfg(not(target_arch = "aarch64"))]
            complete();
            t.idle.fetch_add(1, Release);
        }
    }
    leave();
    Ok(())
}

// One cold control lane for an authenticated stop/rejoin pair. The
// scheduler joins old ordinary senders before sealing it. Physical IRQs
// can coalesce, but at most one reservation can be outstanding and the
// next phase cannot be published until its predecessor was consumed.
use core::sync::atomic::AtomicUsize;
const EMPTY: usize = 0;
const CLAIMED: usize = 3;
const SENT: usize = 4;
const FAILED: usize = 5;
pub(crate) struct Control {
    index: usize,
    state: AtomicUsize,
    posts: AtomicUsize,
    consumed: AtomicUsize,
    waits: AtomicUsize,
    cancelled: AtomicUsize,
}
impl Control {
    pub(crate) fn new(index: usize) -> Self {
        Self {
            index,
            state: AtomicUsize::new(EMPTY),
            posts: AtomicUsize::new(0),
            consumed: AtomicUsize::new(0),
            waits: AtomicUsize::new(0),
            cancelled: AtomicUsize::new(0),
        }
    }
    pub(crate) fn counts(&self) -> [usize; 4] {
        [&self.posts, &self.consumed, &self.waits, &self.cancelled].map(|a| a.load(Acquire))
    }
    pub(crate) fn seal(&self) -> Result {
        let t = active(self.index)?;
        if t.sealed.swap(true, AcqRel) {
            return Err("IPI already sealed");
        }
        // Complete a final directed interrupt after the last ordinary sender.
        // This may coalesce with an earlier unconsumed kick.
        let before = t.idle.load(Acquire);
        send(t)?;
        while t.idle.load(Acquire) == before {
            wait_irq(t)?
        }
        offline(self.index)
    }
    /// The target publishes its receipt only after subscribing. Closure
    /// races the subscription via the ordered closing bit and a single CAS.
    pub(crate) fn wait(&self, phase: usize, ack: &AtomicUsize, closing: &AtomicBool) -> Result {
        let t = &TARGETS[self.index];
        let before = t.idle.load(Acquire);
        if !(1..=2).contains(&phase)
            || !t.sealed.load(Acquire)
            || t.live.load(Acquire) != (phase == 2)
            || self
                .state
                .compare_exchange(EMPTY, phase, SeqCst, Acquire)
                .is_err()
        {
            return Err("invalid control wait");
        }
        ack.store(phase, Release);
        if closing.load(SeqCst)
            && self
                .state
                .compare_exchange(phase, EMPTY, SeqCst, Acquire)
                .is_ok()
        {
            self.cancelled.fetch_add(1, Release);
            return Ok(());
        }
        self.waits.fetch_add(1, Release);
        let mut seen = before;
        loop {
            while t.idle.load(Acquire) == seen {
                wait_irq(t)?
            }
            seen = t.idle.load(Acquire);
            // Delivery can precede the sender's ICR completion. Wait only
            // for that bounded transaction, never for a policy decision.
            let start = machine::ticks();
            let mut state = self.state.load(Acquire);
            while state == CLAIMED {
                if machine::ticks().wrapping_sub(start) > HZ.load(Relaxed) {
                    self.state.store(FAILED, Release);
                    return Err("control sender timeout");
                }
                core::hint::spin_loop();
                state = self.state.load(Acquire);
            }
            match state {
                SENT => {
                    self.consumed.fetch_add(1, Release);
                    self.state.store(EMPTY, Release);
                    return Ok(());
                }
                FAILED => return Err("control sender failed"),
                v if v == phase => continue, // stale interrupt, still subscribed
                _ => return Err("unexpected control generation"),
            }
        }
    }
    fn post(&self, phase: usize, closing: bool) -> Result {
        if self
            .state
            .compare_exchange(phase, CLAIMED, SeqCst, Acquire)
            .is_err()
        {
            return if closing {
                Ok(())
            } else {
                Err("missing control receiver")
            };
        }
        let t = &TARGETS[self.index];
        if !t.sealed.load(Acquire) || send(t).is_err() {
            self.state.store(FAILED, Release);
            return Err("control IPI delivery failed");
        }
        self.posts.fetch_add(1, Release);
        self.state
            .compare_exchange(CLAIMED, SENT, Release, Acquire)
            .map_err(|_| "lost control reservation")?;
        Ok(())
    }
    pub(crate) fn restart(&self) -> Result {
        self.post(1, false)
    }
    pub(crate) fn release(&self) -> Result {
        self.post(2, false)?;
        TARGETS[self.index].sealed.store(false, Release);
        Ok(())
    }
    pub(crate) fn close(&self) -> Result {
        match self.state.load(SeqCst) {
            phase @ (1 | 2) => self.post(phase, true),
            FAILED => Err("control lane failed"),
            _ => Ok(()), // no registration yet, or a sender already owns it
        }
    }
}

// A statically excluded CPU has no ordinary senders, so it can subscribe
// directly to the sealed control endpoint without a self-IPI or publishing
// live. There is only one phase and no restart.
pub(crate) struct Park {
    control: Control,
    done: AtomicBool,
}

impl Park {
    pub(crate) fn new(index: usize) -> Self {
        Self {
            control: Control::new(index),
            done: AtomicBool::new(false),
        }
    }

    pub(crate) fn wait(&self, cpu: usize) -> Result {
        if cpu != self.control.index {
            return Err("wrong parked CPU");
        }
        let t = prepare(cpu)?;
        if t.live.load(Acquire) || t.sealed.swap(true, AcqRel) {
            return Err("parked CPU already active");
        }
        self.control.wait(1, &AtomicUsize::new(0), &self.done)?;
        if !self.done.load(Acquire) {
            return Err("premature parked CPU release");
        }
        Ok(())
    }

    pub(crate) fn close(&self) -> Result {
        // Paired with Control::wait's SC subscription and recheck. A late
        // arrival cancels locally, or joins the committed send and its IRQ.
        self.done.store(true, SeqCst);
        self.control.close()
    }

    pub(crate) fn counts(&self) -> [usize; 4] {
        self.control.counts()
    }
}
