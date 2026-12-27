//! A policy-local index of irrevocably reserved completion slots.
//!
//! Only the current policy holder admits work or collects its receipt.
//! Publishing a result does not release capacity. Track two sets so an
//! ordinary selection does not read every producer's cache line. A CPU
//! being cycled is masked from the view, never from the live accounting.
use super::MAX_CPUS;

type Mask = [u64; MAX_CPUS / 64];

pub(super) struct Capacity {
    open: Mask,
    idle: Mask,
    remaining: usize,
    depth: usize,
    next: usize,
}

impl Capacity {
    pub(super) const fn new(online: Mask, count: usize, depth: usize) -> Self {
        assert!(depth == 1 || depth == 2);
        Self {
            open: online,
            idle: online,
            remaining: count * depth,
            depth,
            next: 0,
        }
    }

    #[inline]
    pub(super) fn available(&self, cpu: usize) -> bool {
        cpu < MAX_CPUS && self.open[cpu / 64] & (1 << (cpu % 64)) != 0
    }

    #[inline]
    pub(super) fn used(&self, cpu: usize) -> usize {
        if self.idle[cpu / 64] & (1 << (cpu % 64)) != 0 {
            0
        } else if self.available(cpu) {
            1
        } else {
            self.depth
        }
    }

    pub(super) fn reserve(&mut self, cpu: usize) -> Result<usize, &'static str> {
        if !self.available(cpu) {
            return Err("processor inbox occupied");
        }
        let used = self.used(cpu) + 1;
        let keep = !(1 << (cpu % 64));
        self.idle[cpu / 64] &= keep;
        if used == self.depth {
            self.open[cpu / 64] &= keep;
        }
        self.remaining -= 1;
        Ok(used)
    }

    // Called only for enrolled receivers, including a withdrawing CPU.
    pub(super) fn collect(&mut self, cpu: usize) -> Result<usize, &'static str> {
        let used = self
            .used(cpu)
            .checked_sub(1)
            .ok_or("unowned CPU completion")?;
        let bit = 1 << (cpu % 64);
        self.open[cpu / 64] |= bit;
        if used == 0 {
            self.idle[cpu / 64] |= bit;
        }
        self.remaining += 1;
        Ok(used)
    }

    pub(super) fn view(&self, withheld: Option<usize>) -> (Mask, usize) {
        let mut eligible = self.open;
        let mut free = self.remaining;
        if let Some(cpu) = withheld {
            eligible[cpu / 64] &= !(1 << (cpu % 64));
            free -= self.depth - self.used(cpu);
        }
        (eligible, free)
    }

    // A producer can only post a receipt against an existing reservation.
    // Include withdrawing lanes until their last pending result is collected.
    pub(super) fn sources(&self, online: Mask, next: usize) -> Sources {
        Sources {
            bits: core::array::from_fn(|i| online[i] & !self.idle[i]),
            next,
        }
    }

    // A supplemental selector needs a tentative CPU for rseq, and may
    // return no work or bind a different processor. A probe never rotates.
    pub(super) fn probe(&self, withheld: Option<usize>) -> Option<usize> {
        first(self.idle, self.next, withheld)
    }

    pub(super) fn selected(&mut self, cpu: usize) {
        self.next = (cpu + 1) % MAX_CPUS;
    }

    pub(super) fn choose(&mut self, withheld: Option<usize>, idle_only: bool) -> Option<usize> {
        let cpu = self.probe(withheld).or_else(|| {
            if self.depth == 2 && !idle_only {
                first(self.open, self.next, withheld)
            } else {
                None
            }
        })?;
        self.selected(cpu);
        Some(cpu)
    }
}

// Copy the reservations before dropping POLICY. A later policy holder can
// admit more work, and is responsible for its own handoff after unlocking.
pub(super) struct Sources {
    bits: Mask,
    next: usize,
}

impl Iterator for Sources {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        let cpu = first(self.bits, self.next, None)?;
        self.bits[cpu / 64] &= !(1 << (cpu % 64));
        self.next = (cpu + 1) % MAX_CPUS;
        Some(cpu)
    }
}

fn first(mut mask: Mask, next: usize, withheld: Option<usize>) -> Option<usize> {
    if let Some(cpu) = withheld {
        mask[cpu / 64] &= !(1 << (cpu % 64));
    }
    let start = next / 64;
    let word = mask[start] & (!0 << (next % 64));
    if word != 0 {
        return Some(start * 64 + word.trailing_zeros() as usize);
    }
    for j in 1..=mask.len() {
        let i = (start + j) % mask.len();
        if mask[i] != 0 {
            return Some(i * 64 + mask[i].trailing_zeros() as usize);
        }
    }
    None
}
