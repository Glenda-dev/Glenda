//! Snapshot an open idle interval without timer ticks or interrupting a
//! sleeping CPU. One writer per CPU, independent concurrent readers.
use core::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

const OPEN: u64 = 1 << 63;
const MASK: u64 = !OPEN;

pub(super) struct Idle(AtomicU64);
impl Idle {
    pub(super) const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    // Use the low 63 bits for modular clock differences, including
    // platforms whose absolute physical counter starts at a high value.
    pub(super) fn enter(&self, begin: u64) {
        let previous = self.0.load(Relaxed);
        debug_assert_eq!(previous & OPEN, 0);
        self.0
            .store(OPEN | (previous.wrapping_sub(begin) & MASK), Release);
    }

    pub(super) fn exit(&self, end: u64) {
        let offset = self.0.load(Relaxed);
        debug_assert_ne!(offset & OPEN, 0);
        self.0.store(offset.wrapping_add(end) & MASK, Release);
    }

    pub(super) fn ticks(&self, clock: impl Fn() -> u64) -> u64 {
        loop {
            let state = self.0.load(Acquire);
            if state & OPEN == 0 {
                return state;
            }
            // A reader may have been preempted while sampling the clock.
            // Recheck so it cannot charge the following active period.
            let elapsed = state.wrapping_add(clock()) & MASK;
            if state == self.0.load(Acquire) {
                return elapsed;
            }
        }
    }
}
