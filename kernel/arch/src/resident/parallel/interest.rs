//! Negative membership only. A nonempty bucket requires a trip through
//! the service even if the key (or address space) ultimately differs.
//! There is one writer: the holder of this Persona instance. No references
//! to tasks, VM pages, or wait objects escape to the local reader.
use core::sync::atomic::{
    AtomicU8, AtomicU64,
    Ordering::{Relaxed, SeqCst},
    fence,
};

const BUCKETS: usize = 128;
const NONE: u8 = u8::MAX;

#[repr(align(128))]
struct Bucket(AtomicU64);

pub(super) struct Directory {
    buckets: [Bucket; BUCKETS],
    // Private to the writer. Readers inspect only the selected cache line.
    by_slot: [AtomicU8; 64],
}

impl Directory {
    pub(super) const fn new() -> Self {
        Self {
            buckets: [const { Bucket(AtomicU64::new(0)) }; BUCKETS],
            by_slot: [const { AtomicU8::new(NONE) }; 64],
        }
    }

    fn bucket(key: u64) -> usize {
        ((key >> 2) ^ (key >> 12) ^ (key >> 22)) as usize & (BUCKETS - 1)
    }

    /// Publish before the registering task's final, fenced value check.
    /// A move publishes the new address first. At no point may both keys
    /// be provably absent. Re-arming an existing slot is idempotent.
    pub(super) fn insert(&self, slot: usize, key: u64) -> Result<(), i64> {
        if !(1..=64).contains(&slot) || key & 3 != 0 {
            return Err(-22);
        }
        let i = slot - 1;
        let bit = 1u64 << i;
        let next = Self::bucket(key);
        let old = self.by_slot[i].load(Relaxed);
        if usize::from(old) != next {
            self.buckets[next].0.fetch_or(bit, SeqCst);
            self.by_slot[i].store(next as u8, Relaxed);
            if old != NONE {
                self.buckets[usize::from(old)].0.fetch_and(!bit, SeqCst);
            }
        }
        Ok(())
    }

    pub(super) fn release(&self, mut retired: u64) {
        while retired != 0 {
            let i = retired.trailing_zeros() as usize;
            retired &= retired - 1;
            let old = self.by_slot[i].load(Relaxed);
            if old != NONE {
                self.buckets[usize::from(old)]
                    .0
                    .fetch_and(!(1u64 << i), SeqCst);
                self.by_slot[i].store(NONE, Relaxed);
            }
        }
    }

    pub(super) fn empty(&self, key: u64) -> bool {
        // The caller's userspace store must precede this load, including
        // on machines with a store buffer. The registering side publishes
        // before re-reading the user word. Either it observes the change,
        // or this call cannot complete using the negative result.
        fence(SeqCst);
        self.buckets[Self::bucket(key)].0.load(SeqCst) == 0
    }

    #[cfg(any(test, debug_assertions))]
    pub(super) fn consistent(&self, expected: u64) -> bool {
        let mut all = 0;
        for (index, bucket) in self.buckets.iter().enumerate() {
            let mut bits = bucket.0.load(Relaxed);
            if bits & all != 0 {
                return false;
            }
            all |= bits;
            while bits != 0 {
                let i = bits.trailing_zeros() as usize;
                if self.by_slot[i].load(Relaxed) != index as u8 {
                    return false;
                }
                bits &= bits - 1;
            }
        }
        all == expected
            && self
                .by_slot
                .iter()
                .enumerate()
                .all(|(i, entry)| (entry.load(Relaxed) != NONE) == (all & (1u64 << i) != 0))
    }
}
