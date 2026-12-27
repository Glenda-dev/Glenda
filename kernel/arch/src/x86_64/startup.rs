//! Directed startup only. No broadcast, delivery to the BSP, legacy PIC
//! startup or firmware calls. The BSP waits for a separate software ACK.
use super::{APIC, LVT, MASK, Ordering, X2, asm, read, set, ticks, write};

fn mmio(reg: u64) -> u32 {
    // SAFETY: Only the validated xAPIC window is read, after setup_timer.
    unsafe { ((APIC + reg) as *const u32).read_volatile() }
}
fn identity() -> u64 {
    if X2.load(Ordering::Acquire) {
        read(0x802)
    } else {
        u64::from(mmio(0x20) >> 24)
    }
}
fn idle(hz: u64) -> bool {
    if X2.load(Ordering::Relaxed) {
        return true;
    }
    let start = ticks();
    while mmio(0x300) & 4096 != 0 {
        if ticks().wrapping_sub(start) >= hz / 10 {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}
pub(super) fn send(id: u64, command: u32, hz: u64) -> bool {
    if !idle(hz) {
        return false;
    }
    // SAFETY: Complete publication of the AP slot before the doorbell.
    unsafe {
        asm!("mfence", "lfence", options(nostack));
    }
    if X2.load(Ordering::Relaxed) {
        write(0x830, id << 32 | u64::from(command));
    } else {
        set(0x310, (id as u32) << 24);
        set(0x300, command);
    }
    idle(hz)
}
fn delay(ticks_to_wait: u64) {
    let begin = ticks();
    while ticks().wrapping_sub(begin) < ticks_to_wait {
        core::hint::spin_loop();
    }
}

pub fn startup(id: u64, vector: u64, bsp: u64, hz: u64) -> i64 {
    let x2 = X2.load(Ordering::Acquire);
    if id == bsp
        || bsp != identity()
        || id >= if x2 { u32::MAX as u64 } else { 255 }
        || !(1..=0x9e).contains(&vector)
        || hz == 0
    {
        return -22;
    }
    if !send(id, 0x4500, hz) {
        return -110;
    }
    delay(hz.div_ceil(100));
    for _ in 0..2 {
        if !send(id, 0x4600 | vector as u32, hz) {
            return -110;
        }
        delay(hz.div_ceil(5000));
    }
    0
}

pub fn secondary_id() -> Option<u64> {
    let mut base = read(0x1b);
    if base & 0x900 != 0x800 {
        return None;
    }
    if X2.load(Ordering::Acquire) {
        if base & 0x400 == 0 {
            if core::arch::x86_64::__cpuid(1).ecx & (1 << 21) == 0 {
                return None;
            }
            write(0x1b, base | 0x400);
            base = read(0x1b);
            if base & 0x400 == 0 {
                return None;
            }
        }
    } else if base & 0x400 != 0 || base & !4095 != BASE.load(Ordering::Acquire) {
        return None;
    }
    set(0x350, MASK);
    set(0x360, MASK);
    set(LVT, MASK | 32);
    set(0x380, 0);
    Some(identity())
}
pub(super) static BASE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
