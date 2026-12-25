//! The first subject has one boot-CPU budget. No other task can run during
//! replenishment, and secondary processors do not share this state.

use crate::{
    machine,
    platform::{fail, log},
};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use glenda_core::{boot::BootInfo, budget::FirstBudget};
use spin::Mutex;

static PROBE: AtomicBool = AtomicBool::new(true);
static REPLENISHMENTS: AtomicU64 = AtomicU64::new(0);
static FIRST_END: AtomicU64 = AtomicU64::new(0);
static BUDGET: Mutex<Option<FirstBudget>> = Mutex::new(None);

/// Read-only progress witness for diagnostics on the boot CPU. This is
/// not a synchronization point or a source of permission to run.
pub(crate) fn replenishments() -> u64 {
    REPLENISHMENTS.load(Ordering::Relaxed)
}

/// Test a real interrupt before publishing the first subject. A counter
/// that advances without ever delivering an interrupt is insufficient.
pub fn begin(boot: &BootInfo<'_>) -> Result<(), &'static str> {
    machine::setup_timer(boot)?;
    let begin = machine::ticks();
    let when = begin
        .checked_add(boot.clock_hz().div_ceil(1000))
        .ok_or("probe deadline")?;
    machine::arm_timer(when)?;
    machine::enable_preemption();
    while PROBE.load(Ordering::Acquire) {
        if machine::ticks().wrapping_sub(begin) >= boot.clock_hz() {
            machine::disable_preemption();
            return Err("missing local timer interrupt");
        }
        core::hint::spin_loop();
    }
    machine::disable_preemption();
    if machine::ticks() < when {
        return Err("early local timer interrupt");
    }
    log(format_args!("GLENDA:PREEMPT"));
    let (budget, deadline) = FirstBudget::new(
        machine::ticks(),
        boot.clock_hz(),
        boot.first_budget(),
        boot.first_period(),
    )
    .ok_or("invalid boot budget")?;
    *BUDGET.lock() = Some(budget);
    FIRST_END.store(deadline, Ordering::Relaxed);
    machine::arm_timer(deadline)?;
    machine::enable_preemption();
    Ok(())
}

pub fn finish() {
    machine::disable_preemption();
    machine::stop_timer().unwrap_or_else(|e| fail(e));
    #[cfg(target_arch = "x86_64")]
    machine::retire_boot_irq().unwrap_or_else(|e| fail(e));
    *BUDGET.lock() = None;
    log(format_args!(
        "first_replenishments={}",
        REPLENISHMENTS.load(Ordering::Relaxed)
    ));
}

/// A boot-only nested execution can shorten the hardware deadline, but
/// must never extend or reset the owner's existing period or allowance.
/// The boot CPU changes deadlines only with interrupts masked.
pub(super) fn arm_nested(limit: u64) {
    machine::arm_timer(FIRST_END.load(Ordering::Relaxed).min(limit)).unwrap_or_else(|e| fail(e));
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn glenda_budget_irq() {
    machine::acknowledge_timer().unwrap_or_else(|e| fail(e));
    if PROBE.swap(false, Ordering::AcqRel) {
        return;
    }
    // The boot CPU is the sole owner. Normal code accesses this slot only
    // while IRQs are masked. Nested interrupts cannot contend with this one.
    let now = machine::ticks();
    if now < FIRST_END.load(Ordering::Relaxed) {
        // A shorter nested limit fired. Do not replenish the owner early.
        if !crate::carrier::budget(now) {
            fail("early boot timer");
        }
        return;
    }
    let window = BUDGET
        .try_lock()
        .and_then(|mut state| state.as_mut()?.preempt(now))
        .unwrap_or_else(|| fail("boot budget expired"));
    while machine::ticks() < window.ready {
        core::hint::spin_loop();
    }
    REPLENISHMENTS.fetch_add(1, Ordering::Relaxed);
    FIRST_END.store(window.expires, Ordering::Relaxed);
    if !crate::carrier::budget(now) {
        machine::arm_timer(window.expires).unwrap_or_else(|e| fail(e));
    }
}
