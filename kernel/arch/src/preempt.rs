//! The first subject has one boot-CPU budget. No other task can run during
//! ordinary replenishment. An explicitly reserved boot carrier can own
//! the timer instead, while the first subject is off CPU.

use crate::{
    machine,
    platform::{fail, log},
};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use glenda_core::{boot::BootInfo, budget::FirstBudget};
use spin::Mutex;

static PROBE: AtomicBool = AtomicBool::new(true);
static REPLENISHMENTS: AtomicU64 = AtomicU64::new(0);
static RESERVED: AtomicBool = AtomicBool::new(false);
#[cfg(target_arch = "aarch64")]
static RESERVED_END: AtomicU64 = AtomicU64::new(0);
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
    FIRST_END.store(0, Ordering::Relaxed);
    *BUDGET.lock() = None;
    log(format_args!(
        "first_replenishments={}",
        REPLENISHMENTS.load(Ordering::Relaxed)
    ));
}

/// A restored calendar is necessary but not sufficient to retire a
/// reservation. The boot scheduler must also prove the service handoff.
pub(super) fn first_online() -> bool {
    FIRST_END.load(Ordering::Relaxed) != 0 && !RESERVED.load(Ordering::Relaxed)
}

/// Read one ordinary window with interrupts masked on the boot CPU.
pub(super) fn first_sample() -> Option<(u64, u64)> {
    first_online().then(|| (machine::ticks(), FIRST_END.load(Ordering::Relaxed)))
}

/// Called on the masked boot CPU only after the exact rescue owner was
/// admitted. Consume the tail of the ordinary window before changing owner.
pub(super) fn withhold_first() -> (u64, u64) {
    let end = FIRST_END.load(Ordering::Relaxed);
    while machine::ticks() < end {
        core::hint::spin_loop()
    }
    let now = machine::ticks();
    if RESERVED.swap(true, Ordering::Relaxed) {
        fail("nested reserve")
    }
    BUDGET
        .lock()
        .as_mut()
        .and_then(|b| b.preempt_for_idle(now))
        .unwrap_or_else(|| fail("reserve transition"));
    (end, now)
}

/// No part of the independent interval belongs to the first subject.
pub(super) fn restore_first() -> (u64, u64, u64) {
    #[cfg(target_arch = "aarch64")]
    RESERVED_END.store(0, Ordering::Relaxed);
    if !RESERVED.swap(false, Ordering::Relaxed) {
        fail("reserve owner")
    }
    let now = machine::ticks();
    let window = BUDGET
        .lock()
        .as_mut()
        .and_then(|b| b.resume_after_idle(now))
        .unwrap_or_else(|| fail("resume calendar"));
    while machine::ticks() < window.ready {
        core::hint::spin_loop()
    }
    REPLENISHMENTS.fetch_add(1, Ordering::Relaxed);
    FIRST_END.store(window.expires, Ordering::Relaxed);
    machine::arm_timer(window.expires).unwrap_or_else(|e| fail(e));
    (now, window.ready, window.expires)
}

/// The only active carrier is already off-stack. Keep the original boot
/// calendar while the CPU idles in WFI/HLT without any scheduler lock.
pub(super) fn sleep_until(deadline: u64) -> (u64, u64) {
    let now = machine::ticks();
    if !first_online() {
        fail("missing calendar")
    }
    // The deadline can pass while switching roots. Do not charge idle
    // time or extend the old permit. The scheduler must still resolve it.
    if deadline <= now {
        arm_nested(u64::MAX);
        return (0, 0);
    }
    BUDGET
        .lock()
        .as_mut()
        .and_then(|b| b.idle(now))
        .unwrap_or_else(|| fail("idle calendar"));
    let sleep = |until| {
        while machine::ticks() < until {
            machine::arm_timer(until).unwrap_or_else(|e| fail(e));
            machine::wait_until_timer(until).unwrap_or_else(|e| fail(e));
        }
    };
    machine::arm_timer(deadline).unwrap_or_else(|e| fail(e));
    let entered = machine::ticks();
    machine::wait_until_timer(deadline).unwrap_or_else(|e| fail(e));
    // Some devices can report a pending interrupt from the old calendar.
    sleep(deadline);
    let fired = machine::ticks();
    let window = BUDGET
        .lock()
        .as_mut()
        .and_then(|b| b.resume_after_idle(machine::ticks()))
        .unwrap_or_else(|| fail("wake calendar"));
    sleep(window.ready);
    FIRST_END.store(window.expires, Ordering::Relaxed);
    machine::arm_timer(window.expires).unwrap_or_else(|e| fail(e));
    if entered < deadline {
        (entered, fired)
    } else {
        (0, 0)
    }
}

/// A boot-only nested execution can shorten the hardware deadline, but
/// must never extend or reset the owner's existing period or allowance.
/// The boot CPU changes deadlines only with interrupts masked.
pub(super) fn arm_nested(limit: u64) {
    let target = if RESERVED.load(Ordering::Relaxed) {
        if limit == u64::MAX {
            return;
        }
        #[cfg(target_arch = "aarch64")]
        RESERVED_END.store(limit, Ordering::Relaxed);
        limit
    } else {
        FIRST_END.load(Ordering::Relaxed).min(limit)
    };
    machine::arm_timer(target).unwrap_or_else(|e| fail(e));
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
    if RESERVED.load(Ordering::Relaxed) || now < FIRST_END.load(Ordering::Relaxed) {
        // A shorter nested limit fired. Do not replenish the owner early.
        if !crate::carrier::budget(now) {
            #[cfg(target_arch = "aarch64")]
            if RESERVED.load(Ordering::Relaxed) {
                let deadline = RESERVED_END.load(Ordering::Relaxed);
                if now < deadline {
                    // A previously asserted level PPI can be delivered
                    // after switching owners. Keep the exact new deadline.
                    machine::arm_timer(deadline).unwrap_or_else(|e| fail(e));
                    return;
                }
                log(format_args!("GLENDA:RESERVED deadline={deadline} now={now} overdue={}", now - deadline));
                fail("reserved service overrun");
            }
            fail("early boot timer");
        }
        return;
    }
    let expires = replenish_first(now);
    if !crate::carrier::budget(now) {
        machine::arm_timer(expires).unwrap_or_else(|e| fail(e));
    }
}

/// No carrier is active and IF is masked. A timer already pending in
/// the APIC must instead go through the normal budget interrupt path.
#[cfg(target_arch = "x86_64")]
pub(super) fn settle_due_first() -> bool {
    let Some((now, end)) = first_sample() else {
        return false;
    };
    if !machine::cancel_due_first(now, end).unwrap_or_else(|e| fail(e)) {
        return false;
    }
    // Include the full cancellation latency in the previous window.
    let expires = replenish_first(machine::ticks());
    machine::arm_timer(expires).unwrap_or_else(|e| fail(e));
    true
}

fn replenish_first(now: u64) -> u64 {
    let window = BUDGET
        .try_lock()
        .and_then(|mut state| state.as_mut()?.preempt(now))
        .unwrap_or_else(|| fail("boot budget expired"));
    while machine::ticks() < window.ready {
        core::hint::spin_loop();
    }
    REPLENISHMENTS.fetch_add(1, Ordering::Relaxed);
    FIRST_END.store(window.expires, Ordering::Relaxed);
    window.expires
}

/// The VM scheduler has already retired the bootstrap budget. Enter only
/// from an off-stack, IRQ-masked supervisor, never a running task.
#[cfg(target_arch="aarch64")]
pub(super) fn reserve_vm_service() -> Result<(), &'static str> {
    if FIRST_END.load(Ordering::Relaxed)!=0 || BUDGET.lock().is_some() ||
        RESERVED.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_err() {
        return Err("overlapping VM service");
    }
    machine::stop_timer()
}

#[cfg(target_arch="aarch64")]
pub(super) fn release_vm_service() -> Result<(), &'static str> {
    machine::stop_timer()?;
    RESERVED_END.store(0,Ordering::Relaxed);
    if !RESERVED.swap(false,Ordering::AcqRel) {return Err("missing VM service")}
    Ok(())
}
