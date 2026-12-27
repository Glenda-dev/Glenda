//! A negative answer from unix-process op 87 is valid only until the
//! next possible signal mutation. One serialized service writer. Readers
//! never enter the process bank or take a lock in this module.
use core::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release, SeqCst},
    fence,
};

#[repr(align(128))]
struct Lane {
    logical: AtomicU64,
    checked: AtomicU64,
}

pub(super) struct Answers<const N: usize> {
    revision: AtomicU64,
    lanes: [Lane; N],
}

pub(super) struct Proof {
    slot: usize,
    logical: u64,
    revision: u64,
}

impl<const N: usize> Answers<N> {
    pub(super) const fn new() -> Self {
        Self {
            revision: AtomicU64::new(2),
            lanes: [const {
                Lane {
                    logical: AtomicU64::new(0),
                    checked: AtomicU64::new(0),
                }
            }; N],
        }
    }

    // SERVICE precedes every write. Clear before invoking the provider.
    // Op 87 selects for one thread and can consume process pending bits.
    // It cannot create pending work for another thread. All other entries,
    // including nested file notifications, mask edits, return, exit and
    // handover, conservatively invalidate every negative answer.
    pub(super) fn before(&self, op: u64, slot: u64) -> Option<u64> {
        if op == 87 && (1..=N as u64).contains(&slot) {
            self.lanes[slot as usize - 1].checked.swap(0, SeqCst);
            None
        } else {
            // A writer owns an odd revision until the operation returns.
            // Exhaustion permanently disables the optimization.
            let odd = self.revision.load(Relaxed) | 1;
            self.revision.swap(odd, SeqCst);
            Some(odd)
        }
    }
    pub(super) fn after(&self, odd: u64) {
        self.revision.store(odd.saturating_add(1), Release);
    }
    pub(super) fn revision(&self) -> u64 {
        self.revision.load(Acquire)
    }

    // Only a successful empty delivery query from the signal-return path
    // may publish. A failed query or a sleeping wait never populates a lane.
    pub(super) fn empty(&self, slot: u64, logical: u64, revision: u64) {
        if revision == 0 || revision & 1 != 0 || self.revision() != revision {
            return;
        }
        let lane = &self.lanes[slot as usize - 1];
        lane.logical.store(logical, Relaxed);
        lane.checked.store(revision, Release);
    }

    pub(super) fn sample(&self, slot: usize, logical: u64) -> Option<Proof> {
        let lane = &self.lanes[slot];
        let revision = lane.checked.load(Acquire);
        (revision != 0
            && revision & 1 == 0
            && lane.logical.load(Acquire) == logical
            && self.revision.load(Acquire) == revision)
            .then_some(Proof {
                slot,
                logical,
                revision,
            })
    }

    // A mutator ordered after this cut can target the next delivery point.
    // The RX release publication must also precede this final check.
    pub(super) fn confirm(&self, proof: Proof) -> bool {
        fence(SeqCst);
        let lane = &self.lanes[proof.slot];
        lane.checked.load(SeqCst) == proof.revision
            && lane.logical.load(Acquire) == proof.logical
            && self.revision.load(SeqCst) == proof.revision
    }
}
