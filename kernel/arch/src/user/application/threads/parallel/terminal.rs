//! Only the root reap has an unconditional STOP + notify-all successor.
//! An ordinary seal or a child exit can reopen without notifying anyone.
use core::sync::atomic::{
    AtomicBool,
    Ordering::{Acquire, Release, SeqCst},
};

pub(super) struct Terminal(AtomicBool);
impl Terminal {
    pub(super) const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    // Called by the SERVICE owner after all execution leases have drained.
    pub(super) fn draining(&self, pid: u64) {
        if pid == 1 {
            self.0.store(true, Release);
        }
    }

    // The caller owns neither a lease nor SERVICE. Do not use READY as
    // an escape: it may still contain jobs while reap withdraws them.
    #[inline]
    pub(super) fn relax(&self, armed: &AtomicBool, stop: &AtomicBool, mut wait: impl FnMut()) {
        if !self.0.load(Acquire) || stop.load(Acquire) {
            core::hint::spin_loop();
            return;
        }
        loop {
            // Pair with STOP.store then armed.swap in notify(all). A kick
            // after the check stays pending. Re-arm after unrelated IRQs.
            armed.store(true, SeqCst);
            if stop.load(SeqCst) {
                break;
            }
            wait();
        }
        armed.store(false, SeqCst);
    }
}
