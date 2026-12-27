//! Little-endian shared words. All producer cursors and capacities are
//! private. The strategy's mutable Decision is never read after admission.
use super::*;
use core::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
    fence,
};

pub type Record = [u64; 8];
pub const HEADER: usize = 256;
pub fn bytes(n: usize, granule: u64) -> Result<u64> {
    if !n.is_power_of_two()
        || !(16..=4096).contains(&n)
        || !granule.is_power_of_two()
        || granule < 4096
    {
        return Err(INVALID);
    }
    (256 + 64 * n as u64)
        .checked_next_multiple_of(granule)
        .ok_or(RANGE)
}

/// Supplied only after the mapping owner has checked that both ordinary
/// Frames are dedicated to this window, resident, NX, and not lent or DMA.
/// The protected aliases must name the indicated OIDs and address space.
/// The strategy gets RW and RO mappings respectively.
pub struct Pages<'a> {
    pub decision: &'a [AtomicU64],
    pub events: &'a [AtomicU64],
    pub frames: [u64; 2],
    pub address: u64,
    pub va: [u64; 2],
    pub granule: u64,
}
impl Pages<'_> {
    pub(super) fn validate(&self, n: usize, va: [u64; 2]) -> Result<u64> {
        let size = bytes(n, self.granule)?;
        if self.frames[0] == self.frames[1]
            || self.va != va
            || va[0].abs_diff(va[1]) < size
            || va
                .iter()
                .any(|v| *v == 0 || v % self.granule != 0 || v.checked_add(size).is_none())
            || [self.decision, self.events]
                .iter()
                .any(|p| p.len() as u64 != size / 8)
        {
            return Err(RANGE);
        }
        let a = self.decision.as_ptr() as usize;
        let b = self.events.as_ptr() as usize;
        if (a.abs_diff(b) as u64) < size {
            return Err(INVALID);
        }
        Ok(size)
    }
}

// Merge adjacent, out-of-order IDs. Unlike a high-water mark this allows
// arbitrary unused IDs. Fragmented histories can exhaust charged metadata.
struct History<const N: usize>([Option<(u64, u64)>; N]);
impl<const N: usize> History<N> {
    fn insert(&mut self, id: u64) -> Result<()> {
        if id == 0 {
            return Err(INVALID);
        }
        let (mut left, mut right, mut free) = (None, None, None);
        for (i, slot) in self.0.iter().enumerate() {
            match *slot {
                Some((a, b)) if (a..=b).contains(&id) => return Err(STALE),
                Some((_, b)) if b == id - 1 => left = Some(i),
                Some((a, _)) if a - 1 == id => right = Some(i),
                None => free = Some(i),
                _ => {}
            }
        }
        match (left, right) {
            (Some(i), Some(j)) => {
                let hi = self.0[j].take().unwrap().1;
                self.0[i].as_mut().unwrap().1 = hi;
            }
            (Some(i), None) => self.0[i].as_mut().unwrap().1 = id,
            (None, Some(i)) => self.0[i].as_mut().unwrap().0 = id,
            _ => self.0[free.ok_or(AGAIN)?] = Some((id, id)),
        }
        Ok(())
    }
}

pub(super) struct Ring<'a, const N: usize> {
    pub epoch: u64,
    pub head: u64,
    tail: u64,
    ack: u64,
    pages: Pages<'a>,
    history: History<N>,
    // One private terminal record per accepted decision, even when the
    // consumer holds the entire published ring. Never overwrite a CQE.
    pending: [Record; N],
    start: usize,
    len: usize,
    reserved: usize,
    pub permits: usize,
    pub signal: bool,
    latest: bool,
}
impl<'a, const N: usize> Ring<'a, N> {
    pub fn new(pages: Pages<'a>, cpu: u32, epoch: u64, cpu_epoch: u64, size: u64) -> Self {
        for a in pages.decision.iter().chain(pages.events) {
            a.store(0, Relaxed)
        }
        let ring = Self {
            epoch,
            head: 0,
            tail: 0,
            ack: 0,
            pages,
            history: History([None; N]),
            pending: [[0; 8]; N],
            start: 0,
            len: 0,
            reserved: 0,
            permits: 0,
            signal: false,
            latest: false,
        };
        ring.store(0, u64::from_le_bytes(*b"GSC1\x01\0\0\0"));
        ring.store(8, u64::from(cpu) | (u64::from(N.trailing_zeros()) << 32));
        ring.store(24, cpu_epoch);
        ring.store(32, size);
        ring.store(200, 1);
        ring.store(16, epoch);
        ring
    }
    fn store(&self, offset: usize, value: u64) {
        self.pages.events[offset / 8].store(value.to_le(), Release)
    }
    pub fn snapshot(&self) -> Record {
        let slot = (self.head as usize) & (N - 1);
        fence(Acquire);
        core::array::from_fn(|i| u64::from_le(self.pages.decision[32 + 8 * slot + i].load(Acquire)))
    }
    pub fn credit(&self, k: usize) -> Result<()> {
        if self.tail > u64::MAX - 1 - (self.len + self.reserved + k) as u64 {
            return Err(EXHAUSTED);
        }
        if self.len + self.reserved + k > N {
            return Err(AGAIN);
        }
        Ok(())
    }
    pub fn admit(&mut self, id: u64) -> Result<()> {
        if self.head == u64::MAX {
            return Err(EXHAUSTED);
        }
        self.credit(1)?;
        self.history.insert(id)?;
        self.reserved += 1;
        self.permits += 1;
        Ok(())
    }
    pub fn commit(&mut self) {
        self.head += 1;
        self.store(64, self.head)
    }
    pub fn reserve(&mut self) -> Result<()> {
        self.credit(1)?;
        self.reserved += 1;
        Ok(())
    }
    pub fn release(&mut self) {
        self.reserved -= 1;
    }
    pub fn settle(&mut self, event: Record) {
        self.permits -= 1;
        self.release();
        self.emit(event)
    }
    pub fn emit(&mut self, event: Record) {
        debug_assert!(self.credit(1).is_ok());
        if self.tail - self.ack < N as u64 {
            self.write(event)
        } else {
            self.pending[(self.start + self.len) & (N - 1)] = event;
            self.len += 1;
            if self.len == 1 {
                self.store(208, 1);
                self.signal = true
            }
        }
    }
    fn write(&mut self, mut event: Record) {
        self.signal |= self.tail == self.ack;
        let start = 32 + 8 * ((self.tail as usize) & (N - 1));
        self.tail += 1;
        event[0] = self.tail;
        for (i, v) in event.into_iter().enumerate() {
            self.pages.events[start + i].store(v.to_le(), Relaxed)
        }
        self.store(200, self.tail + 1);
        self.store(128, self.tail);
    }
    pub fn ack(&mut self, next: u64) -> Result<u64> {
        if !(self.ack..=self.tail).contains(&next) {
            return Err(RANGE);
        }
        fence(Acquire);
        self.ack = next;
        self.store(192, next);
        while self.len != 0 && self.tail - self.ack < N as u64 {
            self.write(self.pending[self.start]);
            self.start = (self.start + 1) & (N - 1);
            self.len -= 1;
        }
        if self.len == 0 && !self.latest {
            self.store(208, 0)
        }
        Ok(self.tail)
    }
    pub fn cpu_epoch(&self, epoch: u64) {
        self.store(24, epoch)
    }
    pub fn tail(&self) -> u64 {
        self.tail
    }
    pub fn latest(&mut self, needed: bool) {
        if needed && !self.latest && self.len == 0 {
            self.signal = true
        }
        self.latest = needed;
        self.store(208, u64::from(needed || self.len > 0))
    }
    pub fn empty(&self) -> bool {
        self.ack == self.tail && !self.latest && self.len == 0 && self.reserved == 0
    }
    pub fn retained<'b>(&'b self, latest: &'b [Option<Record>]) -> Retained<'b> {
        Retained {
            events: self.pages.events,
            latest,
            pending: &self.pending,
            start: self.start,
            len: self.len,
        }
    }
    pub fn invalidate(&self) {
        self.store(16, 0)
    }
}
