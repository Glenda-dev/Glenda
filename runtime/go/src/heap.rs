//! A single nonmoving allocation class in an exclusively lent RAM span.
//! The owner serializes mutator access with marking and stops it for sweep.
//! Slot identities are never stored in Go pointer fields.
use super::{
    Error, Layout,
    collector::{Object, collect},
};
use core::cell::Cell;

mod mark;
pub use mark::{Color, MarkCycle};

/// Allocation identity plus an interior byte offset, or a nil pointer.
pub type Pointer = Option<(Allocation, usize)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allocation {
    epoch: u64,
    slot: usize,
    serial: u64,
}

#[derive(Clone, Copy)]
struct Live {
    serial: u64,
    layout: Layout<'static>,
}

/// WORDS is the size class. N bounds both the number of allocations and
/// the scratch used while collecting. No Rust allocator is involved.
pub struct Heap<'a, const N: usize, const WORDS: usize> {
    span: &'a [Cell<[u64; WORDS]>],
    live: [Option<Live>; N],
    epoch: u64,
    serial: u64,
}

impl<'a, const N: usize, const WORDS: usize> Heap<'a, N, WORDS> {
    /// The caller supplies a fresh epoch for each registration of the span.
    pub fn new(span: &'a mut [[u64; WORDS]; N], epoch: u64) -> Result<Self, Error> {
        if N == 0 || WORDS == 0 || epoch == 0 {
            return Err(Error::Layout);
        }
        span.fill([0; WORDS]);
        Ok(Self {
            span: Cell::from_mut(&mut span[..]).as_slice_of_cells(),
            live: [None; N],
            epoch,
            serial: 0,
        })
    }

    fn lookup(&self, allocation: Allocation) -> Result<Live, Error> {
        self.live
            .get(allocation.slot)
            .copied()
            .flatten()
            .filter(|slot| allocation.epoch == self.epoch && allocation.serial == slot.serial)
            .ok_or(Error::Stale)
    }

    pub fn allocate(&mut self, layout: Layout<'static>) -> Result<Allocation, Error> {
        layout.validate(&[0; WORDS])?;
        let slot = self
            .live
            .iter()
            .position(Option::is_none)
            .ok_or(Error::Capacity)?;
        self.serial = self.serial.checked_add(1).ok_or(Error::Capacity)?;
        self.live[slot] = Some(Live {
            serial: self.serial,
            layout,
        });
        Ok(Allocation {
            epoch: self.epoch,
            slot,
            serial: self.serial,
        })
    }

    /// A native pointer is valid only while rooted in the registered span.
    pub fn address(&self, allocation: Allocation) -> Result<u64, Error> {
        self.lookup(allocation)?;
        Ok(self.span[allocation.slot].as_ptr() as u64)
    }

    pub fn read(&self, allocation: Allocation) -> Result<[u64; WORDS], Error> {
        self.lookup(allocation)?;
        Ok(self.span[allocation.slot].get())
    }

    fn store(
        &mut self,
        allocation: Allocation,
        slot: usize,
        value: u64,
        pointer: bool,
    ) -> Result<(), Error> {
        let layout = self.lookup(allocation)?.layout;
        if slot >= WORDS || layout.pointer(slot) != pointer {
            return Err(Error::Layout);
        }
        let cell = &self.span[allocation.slot];
        let mut words = cell.get();
        words[slot] = value;
        cell.set(words);
        Ok(())
    }

    pub fn scalar(&mut self, allocation: Allocation, slot: usize, value: u64) -> Result<(), Error> {
        self.store(allocation, slot, value, false)
    }

    pub fn link(
        &mut self,
        allocation: Allocation,
        slot: usize,
        target: Option<Allocation>,
    ) -> Result<(), Error> {
        self.link_interior(allocation, slot, target.map(|a| (a, 0)))
    }

    fn pointer(&self, target: Pointer) -> Result<u64, Error> {
        let Some((a, offset)) = target else {
            return Ok(0);
        };
        let base = self.address(a)?;
        if offset >= size_of::<[u64; WORDS]>() {
            return Err(Error::Pointer);
        }
        base.checked_add(offset as u64).ok_or(Error::Pointer)
    }

    pub fn link_interior(
        &mut self,
        allocation: Allocation,
        slot: usize,
        target: Pointer,
    ) -> Result<(), Error> {
        self.store(allocation, slot, self.pointer(target)?, true)
    }

    fn release(&mut self, index: usize) {
        self.span[index].set([0; WORDS]);
        self.live[index] = None;
    }

    pub fn live_count(&self) -> usize {
        self.live.iter().flatten().count()
    }

    /// Follow exact maps in live cells only. A bad pointer or invalid map
    /// leaves all bytes and allocation identities intact. The release phase
    /// clears backing RAM before making a slot available to the next caller.
    pub fn sweep(&mut self, roots: &[u64]) -> Result<usize, Error> {
        let snapshots: [[u64; WORDS]; N] = core::array::from_fn(|i| self.span[i].get());
        let mut objects: [Object<'_>; N] = core::array::from_fn(|_| Object {
            base: 0,
            words: &[],
            layout: Layout {
                bytes: 0,
                pointer_bytes: 0,
                bitmap: &[],
            },
        });
        let mut count = 0;
        for (i, meta) in self.live.iter().enumerate() {
            if let Some(live) = meta {
                objects[count] = Object {
                    base: self.span[i].as_ptr() as u64,
                    words: &snapshots[i],
                    layout: live.layout,
                };
                count += 1;
            }
        }
        let base = self.span[0].as_ptr() as u64;
        collect(&objects[..count], roots, &mut [0; N], |address| {
            let index = ((address - base) as usize) / size_of::<[u64; WORDS]>();
            self.release(index);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NODE: Layout<'static> = Layout {
        bytes: 16,
        pointer_bytes: 8,
        bitmap: &[1],
    };

    #[test]
    fn cycle_alias_and_nonmoving_reuse() {
        let mut span = [[0; 2]; 4];
        let mut h = Heap::new(&mut span, 1).unwrap();
        let a = h.allocate(NODE).unwrap();
        let dead = h.allocate(NODE).unwrap();
        let b = h.allocate(NODE).unwrap();
        let other = h.allocate(NODE).unwrap();
        h.link(a, 0, Some(b)).unwrap();
        h.link(b, 0, Some(a)).unwrap();
        h.link(dead, 0, Some(other)).unwrap();
        h.link(other, 0, Some(dead)).unwrap();
        let old = h.address(dead).unwrap();
        h.scalar(a, 1, old).unwrap();
        assert_eq!(h.allocate(NODE), Err(Error::Capacity));
        let address = h.address(b).unwrap();
        assert_eq!(h.sweep(&[address + 15]), Ok(2));
        assert_eq!(h.address(b), Ok(address));
        assert_eq!(h.read(dead), Err(Error::Stale));
        assert_eq!(h.sweep(&[old]), Err(Error::Pointer));
        assert_eq!(h.live_count(), 2);
        let fresh = h.allocate(NODE).unwrap();
        assert_eq!(h.address(fresh), Ok(old));
        assert_eq!(h.read(fresh), Ok([0, 0]));
        assert_eq!(h.link(a, 0, Some(dead)), Err(Error::Stale));
        assert_eq!(h.scalar(a, 0, old), Err(Error::Layout));
        assert_eq!(h.link(a, 1, Some(fresh)), Err(Error::Layout));
        assert_eq!(h.sweep(&[]), Ok(3));
        assert_eq!(span, [[0, 0]; 4]);
    }

    #[test]
    fn failed_scan_is_atomic_and_old_epoch_is_invalid() {
        let mut span = [[0; 2]; 2];
        let mut h = Heap::new(&mut span, 5).unwrap();
        let a = h.allocate(NODE).unwrap();
        let b = h.allocate(NODE).unwrap();
        h.scalar(a, 1, 42).unwrap();
        let address = h.address(b).unwrap();
        assert_eq!(h.sweep(&[address, address + 16]), Err(Error::Pointer));
        assert_eq!(h.read(a), Ok([0, 42]));
        assert_eq!(h.sweep(&[]), Ok(2));
        let mut new = Heap::new(&mut span, 6).unwrap();
        new.allocate(NODE).unwrap();
        assert_eq!(new.read(a), Err(Error::Stale));
    }
}
