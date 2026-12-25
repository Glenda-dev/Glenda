//! Restricted physical page allocator call path. The signed Go memory
//! service chooses each frame. Rust consumes and returns ordered batches,
//! never choosing a free frame or making a nested ordinary gateway call.
#[path = "vm/layout.rs"]
pub(crate) mod layout;

use crate::platform::fail;

const BATCH: usize = 64;

unsafe extern "C" {
    fn glenda_leaf_call(entry: u64, stack: u64, reason: u64, argument: u64) -> u64;
}

// Borrow the bank separately from the lease buffers so each batch can
// move directly between them without a temporary on the kernel stack.
struct Bank(u64);

impl Bank {
    fn record(&mut self) -> &mut [u64; 512] {
        // SAFETY: Exclusively owned and mapped RW/NX until final shutdown.
        unsafe { &mut *(self.0 as *mut [u64; 512]) }
    }
}

pub struct Pages {
    entry: u64,
    bank: Bank,
    stack: u64,
    ready: [u64; BATCH],
    pending: [u64; BATCH],
    next: usize,
    used: usize,
    epoch: u64,
}

impl Pages {
    pub fn new(entry: u64, bank: u64, stack: u64) -> Self {
        Self {
            entry,
            bank: Bank(bank),
            stack,
            ready: [0; BATCH],
            pending: [0; BATCH],
            next: BATCH,
            used: 0,
            epoch: 0,
        }
    }

    /// The non-reentrant leaf has a private stack and control page. The
    /// host invokes it only with the exclusive VM lock on the masked CPU.
    /// No pointer into the VM or a normal service loan crosses this call.
    fn call(&self, op: u64) -> u64 {
        // SAFETY: The signed entry and guard-separated bank are pinned.
        // The leaf has no gate or path back into the VM.
        unsafe { glenda_leaf_call(self.entry, self.stack, op, self.bank.0) }
    }

    pub fn start(&mut self, base: u64, count: usize, epoch: u64) -> Result<(), &'static str> {
        if self.entry == 0 || epoch == 0 || self.epoch != 0 {
            return Err("memory authority");
        }
        self.epoch = epoch;
        let count = count as u64;
        self.bank.record()[4..8].copy_from_slice(&[epoch, count, base, count * 4096]);
        // Slots 9..73 carry the 64-token batch. Only the expanded pool
        // needs the separately pinned allocator metadata grant.
        let storage = if count > 1 << 16 {
            [layout::ALLOCATOR, layout::LARGE_META]
        } else {
            [0, 0]
        };
        self.bank.record()[73..75].copy_from_slice(&storage);
        if self.call(1) != 0 || self.bank.record()[8] != count {
            return Err("memory admission");
        }
        Ok(())
    }

    fn release_batch(&mut self) {
        if self.used != 0 {
            let n = self.used;
            let p = self.bank.record();
            p[5] = n as u64;
            p[9..9 + n].copy_from_slice(&self.pending[..n]);
            if self.call(3) != 0 {
                fail("memory return rejected");
            }
            self.used = 0;
        }
    }

    pub fn take(&mut self, available: usize) -> u64 {
        if self.next == BATCH {
            core::hint::cold_path();
            self.release_batch();
            let count = available.min(BATCH);
            self.bank.record()[5] = count as u64;
            if count == 0
                || self.call(2) != 0
                || self.bank.record()[8] != (available - count) as u64
            {
                fail("memory lease accounting");
            }
            // Only the suffix starting at next is live, even on a short refill.
            self.ready[BATCH - count..].copy_from_slice(&self.bank.record()[9..9 + count]);
            self.next = BATCH - count;
        }
        let key = self.ready[self.next];
        self.next += 1;
        key
    }

    pub fn give(&mut self, key: u64) {
        self.pending[self.used] = key;
        self.used += 1;
        if self.used == BATCH {
            core::hint::cold_path();
            self.release_batch();
        }
    }

    pub fn finish(&mut self, count: usize) -> Result<(), &'static str> {
        while self.next < BATCH {
            self.give(self.ready[self.next]);
            self.next += 1;
        }
        self.release_batch();
        if self.call(4) != count as u64 || self.bank.record()[8] != count as u64 {
            return Err("memory leases still active");
        }
        Ok(())
    }
}
