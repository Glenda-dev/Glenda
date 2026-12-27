//! Per-CPU local APIC. Prefer architectural TSC deadlines. Otherwise measure
//! the one-shot counter against the same TSC used for scheduling.
use super::{AtomicBool, AtomicU64, BootInfo, Ordering, asm, output, read, ticks, write};
use glenda_core::boot::MMIO;

#[path = "expiry.rs"]
mod expiry;
#[path = "startup.rs"]
mod startup;
pub use startup::{secondary_id, startup};

pub const APIC: u64 = 0xffff_ffff_e1c2_0000;
pub const TIMER_CAUSE: u64 = 32;
const LVT: u32 = 0x320;
const MASK: u32 = 1 << 16;
const DEADLINE_MSR: u32 = 0x6e0;
static X2: AtomicBool = AtomicBool::new(false);
#[repr(align(64))]
struct Timer {
    tsc_deadline: AtomicBool,
    counts: AtomicU64,
    interval: AtomicU64,
    deadline: AtomicU64,
    budget: AtomicBool,
}
static TIMERS: [Timer; glenda_core::boot::MAX_CPUS] = [const {
    Timer {
        tsc_deadline: AtomicBool::new(false),
        counts: AtomicU64::new(0),
        interval: AtomicU64::new(0),
        deadline: AtomicU64::new(0),
        budget: AtomicBool::new(false),
    }
}; glenda_core::boot::MAX_CPUS];
fn local() -> &'static Timer {
    &TIMERS[super::index()]
}

fn set(reg: u32, value: u32) {
    if X2.load(Ordering::Relaxed) {
        write(0x800 + (reg >> 4), value.into())
    } else {
        // SAFETY: setup validates the uncached page before first use.
        unsafe { ((APIC + reg as u64) as *mut u32).write_volatile(value) }
    }
}
fn count() -> u32 {
    if X2.load(Ordering::Relaxed) {
        read(0x839) as u32
    } else {
        // SAFETY: The current count is a read-only 32-bit APIC register.
        unsafe { ((APIC + 0x390) as *const u32).read_volatile() }
    }
}

pub fn setup_timer(boot: &BootInfo<'_>) -> Result<(), &'static str> {
    let base = read(0x1b);
    if base & 0x900 != 0x900 {
        return Err("disabled BSP APIC");
    }
    let x2 = base & 0x400 != 0;
    if !x2
        && !boot.memory().any(|r| {
            r.kind == MMIO
                && r.pa == base & !4095
                && r.va == APIC
                && r.bytes == 4096
                && r.flags == 3
                && r.attr == 2
        })
    {
        return Err("missing local APIC window");
    }
    startup::BASE.store(base & !4095, Ordering::Release);
    X2.store(x2, Ordering::Release);
    // Retire firmware's legacy interrupt sources before enabling IF.
    output(0x21, 255);
    output(0xa1, 255);
    setup_local(boot)
}

pub(super) fn setup_secondary_timer(boot: &BootInfo<'_>) -> Result<(), &'static str> {
    let base = read(0x1b);
    if base & 0x900 != 0x800
        || (base & 0x400 != 0) != X2.load(Ordering::Acquire)
        || base & !4095 != startup::BASE.load(Ordering::Acquire)
    {
        return Err("secondary APIC mode");
    }
    setup_local(boot)
}

// Only the BSP touches the legacy PIC or publishes the APIC mode. Each
// processor calibrates and programs its own one-shot independently.
fn setup_local(boot: &BootInfo<'_>) -> Result<(), &'static str> {
    set(0x350, MASK);
    set(0x360, MASK);
    set(LVT, MASK | 32);
    set(0x380, 0);
    set(0x80, 0);
    set(0xf0, 0x1ff);
    if core::arch::x86_64::__cpuid(1).ecx & (1 << 24) != 0 {
        local().tsc_deadline.store(true, Ordering::Relaxed);
        set(LVT, (2 << 17) | 32);
        // SAFETY: Serialize the LVT MMIO store before IA32_TSC_DEADLINE.
        unsafe { asm!("mfence", options(nostack)) }
        write(DEADLINE_MSR, 0);
    } else {
        set(0x3e0, 3); // divide by 16
        set(0x380, u32::MAX);
        let start = ticks();
        let first = count();
        while ticks().wrapping_sub(start) < boot.clock_hz().div_ceil(500) {
            core::hint::spin_loop()
        }
        let last = count();
        let interval = ticks().wrapping_sub(start);
        set(0x380, 0);
        if first <= last || interval == 0 {
            return Err("local APIC timer stopped");
        }
        local()
            .counts
            .store((first - last) as u64, Ordering::Relaxed);
        local().interval.store(interval, Ordering::Relaxed);
        set(LVT, 32);
    }
    Ok(())
}
pub fn arm_timer(deadline: u64) -> Result<(), &'static str> {
    local().deadline.store(deadline, Ordering::Relaxed);
    if local().tsc_deadline.load(Ordering::Relaxed) {
        write(DEADLINE_MSR, deadline.max(1));
    } else {
        let n = (u128::from(deadline.saturating_sub(ticks()))
            * u128::from(local().counts.load(Ordering::Relaxed)))
        .div_ceil(local().interval.load(Ordering::Relaxed).into())
        .clamp(1, u32::MAX.into());
        set(0x380, n as u32);
    }
    Ok(())
}
pub fn stop_timer() -> Result<(), &'static str> {
    if local().tsc_deadline.load(Ordering::Relaxed) {
        write(DEADLINE_MSR, 0)
    } else {
        set(0x380, 0)
    }
    local().deadline.store(0, Ordering::Relaxed);
    Ok(())
}
pub fn acknowledge_timer() -> Result<(), &'static str> {
    let deadline = local().deadline.load(Ordering::Relaxed);
    stop_timer()?;
    set(0xb0, 0);
    // Do not debit a short budget early due to calibration rounding.
    if local().budget.load(Ordering::Relaxed) {
        while ticks() < deadline {
            core::hint::spin_loop()
        }
    }
    Ok(())
}
pub fn wait_until_timer(deadline: u64) -> Result<(), &'static str> {
    while ticks() < deadline {
        arm_timer(deadline)?;
        // SAFETY: Only the local timer can wake this idle CPU.
        unsafe { asm!("sti", "hlt", "cli") }
    }
    stop_timer()
}
// A saved interrupt continuation restores IF only through iretq.
pub(crate) fn resume_budget_irq() {
    local().budget.store(true, Ordering::Relaxed);
}
pub fn enable_preemption() {
    resume_budget_irq();
    // SAFETY: Timer handler and budget are installed.
    unsafe { asm!("sti") }
}
pub fn disable_preemption() {
    // SAFETY: Kernel callers own interrupt state.
    unsafe { asm!("cli") }
    local().budget.store(false, Ordering::Relaxed)
}
#[unsafe(no_mangle)]
extern "C" fn glenda_x86_irq(vector: u64) {
    if vector == 33 {
        return crate::smp::ipi::kernel_kick(super::index());
    }
    if local().budget.load(Ordering::Relaxed) {
        crate::preempt::glenda_budget_irq()
    } else {
        let _ = acknowledge_timer();
    }
}

// Local APIC IRR[32..63]. Reads of the xAPIC register also order the
// preceding timer cancellation before inspecting pending delivery.
fn pending() -> bool {
    if X2.load(Ordering::Relaxed) {
        read(0x821) & 1 != 0
    } else {
        // SAFETY: setup_timer verified this uncached local APIC page.
        unsafe { ((APIC + 0x210) as *const u32).read_volatile() & 1 != 0 }
    }
}

/// Masked boot CPU, between carriers. The calibrated APIC one-shot
/// may still be counting after the TSC deadline. Do not wait for its
/// delivery if cancellation leaves no vector in the local APIC IRR.
pub(crate) fn cancel_due_first(now: u64, end: u64) -> Result<bool, &'static str> {
    expiry::cancel_due(
        now,
        end,
        local().deadline.load(Ordering::Relaxed),
        local().budget.load(Ordering::Relaxed),
        pending,
        stop_timer,
    )
}

/// Cancelling the one-shot timer does not withdraw vector 32 from the
/// APIC IRR. Let the kernel IRQ path acknowledge that final interrupt
/// before the next owner arms a timer and enables IF in ring three.
pub fn retire_boot_irq() -> Result<(), &'static str> {
    if local().budget.load(Ordering::Relaxed) || local().deadline.load(Ordering::Relaxed) != 0 {
        return Err("boot timer still active");
    }
    for _ in 0..4096 {
        if !pending() {
            return Ok(());
        }
        // SAFETY: This CPU still uses its kernel stack and IDT. No budget is
        // live. STI delays delivery through NOP, then CLI restores IF=0.
        unsafe {
            asm!("sti", "nop", "cli");
        }
    }
    Err("pending boot timer")
}

pub(crate) fn ipi_index() -> usize {
    super::index()
}
pub(crate) fn complete_kick() {
    set(0xb0, 0)
}
pub(crate) fn ipi_valid(id: u64) -> bool {
    id < if X2.load(Ordering::Acquire) {
        u32::MAX as u64
    } else {
        255
    }
}
pub(crate) fn send_kick(id: u64, hz: u64) -> Result<(), &'static str> {
    if !ipi_valid(id) || !startup::send(id, 0x4021, hz) {
        return Err("directed APIC interrupt");
    }
    Ok(())
}

pub(crate) fn block_destination() -> u64 {
    if X2.load(Ordering::Acquire) {
        read(0x802)
    } else {
        // SAFETY: setup_timer verified the uncached APIC page.
        u64::from(unsafe { ((APIC + 0x20) as *const u32).read_volatile() } >> 24)
    }
}
fn vector_bit(base: u32, vector: u8) -> bool {
    let reg = base + 16 * (u32::from(vector) / 32);
    let v = if X2.load(Ordering::Acquire) {
        read(0x800 + (reg >> 4)) as u32
    } else {
        // SAFETY: read one aligned ISR or IRR word from the validated APIC.
        unsafe { ((APIC + u64::from(reg)) as *const u32).read_volatile() }
    };
    v & (1 << (vector % 32)) != 0
}
pub(crate) fn block_quiet(vector: u8) -> bool {
    !vector_bit(0x100, vector) && !vector_bit(0x200, vector)
}
pub(crate) fn block_eoi(vector: u8) -> Result<(), &'static str> {
    if !vector_bit(0x100, vector) {
        return Err("unexpected block interrupt owner");
    }
    set(0xb0, 0);
    Ok(())
}
