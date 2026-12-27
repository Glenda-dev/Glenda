//! Bounded diagnostic samples. Never write the UART in a measured span.
//! All clocks are guest platform ticks. Publication follows worker retirement.
use super::*;
use core::sync::atomic::{AtomicBool, AtomicUsize};

static ON: AtomicBool = AtomicBool::new(false);
static USERS: [Once<[u64; 4]>; 512] = [const { Once::new() }; 512];
static WRITES: [Once<[u64; 4]>; 64] = [const { Once::new() }; 64];
static USER_COUNT: AtomicUsize = AtomicUsize::new(0);
static WRITE_COUNT: AtomicUsize = AtomicUsize::new(0);
// Exactly one worker owns the outstanding device command.
static START: AtomicU64 = AtomicU64::new(0);

pub(super) fn configure(writes: bool) -> Result<(), &'static str> {
    let mut args = options()
        .text
        .split_ascii_whitespace()
        .filter_map(|v| v.strip_prefix("glenda.blk.trace="));
    if let Some(v) = args.next() {
        if v != "1"
            || args.next().is_some()
            || !writes
            || options().level != glenda_boot_options::Level::Audit
        {
            return Err("requires audit and async journal writes");
        }
        ON.store(true, Relaxed);
    }
    Ok(())
}

#[inline]
pub(super) fn enabled() -> bool {
    ON.load(Relaxed)
}

#[inline]
pub(super) fn user(cpu: usize, tid: u64, start: u64, end: u64) {
    if enabled() {
        if let Some(slot) = USERS.get(USER_COUNT.fetch_add(1, Relaxed)) {
            slot.call_once(|| [cpu as u64, tid, start, end]);
        }
    }
}

// Record the interval after submit returned EINPROGRESS and before the
// interrupt-driven collect that actually consumed the used descriptor.
pub(super) fn write(tag: u64, offset: u64, entry: u64, status: i64) {
    if tag >> 48 == 0x5342 && status == -115 {
        START.store(machine::ticks(), Relaxed);
    } else if tag >> 48 == 0x4342 && status > 0 && status as u64 == (tag & 65535) * 512 {
        let start = START.swap(0, Relaxed);
        if let Some(slot) = WRITES.get(WRITE_COUNT.fetch_add(1, Relaxed)) {
            slot.call_once(|| [tag >> 16 & 0xffff_ffff, offset, start, entry]);
        }
    }
}

pub(super) fn report(hz: u64) {
    if !ON.swap(false, Relaxed) {
        return;
    }
    let users = USER_COUNT.load(Relaxed);
    let writes = WRITE_COUNT.load(Relaxed);
    detail(format_args!(
        "GLENDA:IO_TIMING hz={hz} users={users} writes={writes}"
    ));
    // Export the attempted counts even on overflow. Replay requires exact
    // sample conservation and rejects any incomplete trace.
    for &[ticket, offset, start, end] in WRITES.iter().filter_map(Once::get) {
        detail(format_args!(
            "GLENDA:IO_WINDOW ticket={ticket} offset={offset} start={start} end={end}"
        ));
    }
    for &[cpu, tid, start, end] in USERS.iter().filter_map(Once::get) {
        detail(format_args!(
            "GLENDA:IO_USER cpu={cpu} tid={tid} start={start} end={end}"
        ));
    }
}
