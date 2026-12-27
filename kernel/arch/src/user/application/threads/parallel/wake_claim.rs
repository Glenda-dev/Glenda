//! Normal wake selection. Alarm cancellation and shutdown use the
//! unconditional exchange. Do not add writes to other CPUs' busy lanes.
use core::sync::atomic::{AtomicBool, Ordering::SeqCst};

#[inline]
pub(super) fn claim(armed: &AtomicBool) -> bool {
    // A false SC load linearizes the old false -> false exchange; a
    // later arm must still recheck READY before sleeping. On true, only
    // the exchange counts: a local IRQ can clear or re-arm in between.
    armed.load(SeqCst) && armed.swap(false, SeqCst)
}
