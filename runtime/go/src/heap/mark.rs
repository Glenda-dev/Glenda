//! Incremental tracing under one owner's exclusive loan. Mutations and
//! bounded trace steps alternate. There are no simultaneous writers or
//! hardware atomics. The owner freezes all external roots at both pauses
//! and includes external pins among the roots. Raw stores from native code
//! must not run outside this protocol.
use super::{Allocation, Error, Heap, Layout, Pointer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    White,
    Gray,
    Black,
}

/// All scratch belongs to this cycle. Dropping it cancels collection and
/// preserves allocations and any completed mutator writes.
#[must_use]
pub struct MarkCycle<'h, 'a, const N: usize, const W: usize> {
    heap: &'h mut Heap<'a, N, W>,
    colors: [Color; N],
    work: [usize; N],
    pending: usize,
    failed: bool,
}

impl<'a, const N: usize, const W: usize> Heap<'a, N, W> {
    /// Capture the initial root snapshot before allowing mutation.
    pub fn begin_mark(&mut self, roots: &[u64]) -> Result<MarkCycle<'_, 'a, N, W>, Error> {
        let mut cycle = MarkCycle {
            heap: self,
            colors: [Color::White; N],
            work: [0; N],
            pending: 0,
            failed: false,
        };
        for &root in roots {
            cycle.shade(root)?;
        }
        Ok(cycle)
    }
}

impl<'a, const N: usize, const W: usize> MarkCycle<'_, 'a, N, W> {
    pub fn heap(&self) -> &Heap<'a, N, W> {
        self.heap
    }

    pub fn color(&self, a: Allocation) -> Result<Color, Error> {
        self.heap.lookup(a)?;
        Ok(self.colors[a.slot])
    }

    fn check(&self) -> Result<(), Error> {
        if self.failed {
            Err(Error::State)
        } else {
            Ok(())
        }
    }

    fn resolve(&self, address: u64) -> Result<usize, Error> {
        let base = self.heap.span[0].as_ptr() as u64;
        let offset = address.checked_sub(base).ok_or(Error::Pointer)?;
        let index =
            usize::try_from(offset / size_of::<[u64; W]>() as u64).map_err(|_| Error::Pointer)?;
        self.heap
            .live
            .get(index)
            .and_then(Option::as_ref)
            .ok_or(Error::Pointer)?;
        Ok(index)
    }

    fn shade(&mut self, address: u64) -> Result<(), Error> {
        if address == 0 {
            return Ok(());
        }
        let index = self.resolve(address).inspect_err(|_| self.failed = true)?;
        if self.colors[index] == Color::White {
            // No slot is reclaimed within a cycle. Each can enter this
            // worklist at most once, even under repeated writes or cycles.
            self.colors[index] = Color::Gray;
            self.work[self.pending] = index;
            self.pending += 1;
        }
        Ok(())
    }

    /// Scan at most budget objects. Zero work does not seal the cycle:
    /// later mutations and the final root snapshot may add new gray slots.
    pub fn step(&mut self, budget: usize) -> Result<usize, Error> {
        self.check()?;
        let mut scanned = 0;
        while scanned < budget && self.pending != 0 {
            self.pending -= 1;
            let index = self.work[self.pending];
            let layout = self.heap.live[index].ok_or(Error::State)?.layout;
            let words = self.heap.span[index].get();
            for (i, word) in words.into_iter().enumerate() {
                if layout.pointer(i) {
                    self.shade(word)?;
                }
            }
            self.colors[index] = Color::Black;
            scanned += 1;
        }
        Ok(scanned)
    }

    /// Apply to managed references in externally maintained root slots
    /// before publishing a change. Invalid edges invalidate the entire cycle.
    pub fn barrier(&mut self, old: u64, new: u64) -> Result<(), Error> {
        self.check()?;
        self.shade(old)?;
        self.shade(new)
    }

    pub fn allocate(&mut self, layout: Layout<'static>) -> Result<Allocation, Error> {
        self.check()?;
        let a = self.heap.allocate(layout)?;
        // New cells start zeroed. Subsequent pointer stores shade targets.
        self.colors[a.slot] = Color::Black;
        Ok(a)
    }

    pub fn scalar(&mut self, a: Allocation, slot: usize, value: u64) -> Result<(), Error> {
        self.check()?;
        self.heap.scalar(a, slot, value)
    }

    pub fn link(
        &mut self,
        a: Allocation,
        slot: usize,
        target: Option<Allocation>,
    ) -> Result<(), Error> {
        self.link_interior(a, slot, target.map(|a| (a, 0)))
    }

    pub fn link_interior(
        &mut self,
        a: Allocation,
        slot: usize,
        target: Pointer,
    ) -> Result<(), Error> {
        self.write_pointer(a, slot, None, target).map(|_| ())
    }

    /// Serialized expected-value replacement. Both operands use checked
    /// allocation identities so a reused address cannot match a stale handle.
    pub fn replace_pointer(
        &mut self,
        a: Allocation,
        slot: usize,
        expected: Pointer,
        target: Pointer,
    ) -> Result<bool, Error> {
        self.write_pointer(a, slot, Some(expected), target)
    }

    fn write_pointer(
        &mut self,
        a: Allocation,
        slot: usize,
        expected: Option<Pointer>,
        target: Pointer,
    ) -> Result<bool, Error> {
        self.check()?;
        let layout = self.heap.lookup(a)?.layout;
        if slot >= W || !layout.pointer(slot) {
            return Err(Error::Layout);
        }
        let old = self.heap.span[a.slot].get()[slot];
        let new = self.heap.pointer(target)?;
        if let Some(expected) = expected
            && old != self.heap.pointer(expected)?
        {
            return Ok(false);
        }
        self.barrier(old, new)?;
        self.heap.store(a, slot, new, true)?;
        Ok(true)
    }

    /// Whole-object assignment requires the same exact descriptor, including
    /// the pointer prefix. Scalar bits are copied without interpretation.
    pub fn copy(&mut self, dst: Allocation, src: Allocation) -> Result<(), Error> {
        self.check()?;
        let a = self.heap.lookup(dst)?.layout;
        let b = self.heap.lookup(src)?.layout;
        if a.bytes != b.bytes || a.pointer_bytes != b.pointer_bytes || a.bitmap != b.bitmap {
            return Err(Error::Layout);
        }
        self.overwrite(dst, a, self.heap.span[src.slot].get())
    }

    pub fn clear(&mut self, dst: Allocation) -> Result<(), Error> {
        self.check()?;
        let layout = self.heap.lookup(dst)?.layout;
        self.overwrite(dst, layout, [0; W])
    }

    fn overwrite(
        &mut self,
        dst: Allocation,
        layout: Layout<'static>,
        new: [u64; W],
    ) -> Result<(), Error> {
        let old = self.heap.span[dst.slot].get();
        for i in 0..W {
            if layout.pointer(i) {
                self.barrier(old[i], new[i])?;
            }
        }
        self.heap.span[dst.slot].set(new);
        Ok(())
    }

    /// Abandon the mark state without reclaiming any slot.
    pub fn cancel(self) {}

    /// At the final pause, rescan roots and drain all pending work before
    /// releasing anything. Validate even unreachable cells before scrub.
    pub fn finish(mut self, roots: &[u64]) -> Result<usize, Error> {
        self.check()?;
        for &root in roots {
            self.shade(root)?;
        }
        self.step(N)?;
        if self.pending != 0 || self.colors.contains(&Color::Gray) {
            return Err(Error::State);
        }
        for (index, meta) in self.heap.live.iter().enumerate() {
            if let Some(live) = meta {
                let words = self.heap.span[index].get();
                live.layout.validate(&words)?;
                for (i, word) in words.into_iter().enumerate() {
                    if word != 0 && live.layout.pointer(i) {
                        let child = self.resolve(word)?;
                        if self.colors[index] == Color::Black && self.colors[child] != Color::Black
                        {
                            return Err(Error::State);
                        }
                    }
                }
            }
        }
        let mut freed = 0;
        for i in 0..N {
            if self.heap.live[i].is_some() && self.colors[i] == Color::White {
                self.heap.release(i);
                freed += 1;
            }
        }
        Ok(freed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Color::*;

    const NODE: Layout<'static> = Layout {
        bytes: 24,
        pointer_bytes: 24,
        bitmap: &[0b101],
    };
    const OTHER: Layout<'static> = Layout {
        bitmap: &[0b011],
        ..NODE
    };

    #[test]
    fn interleavings_match_reference_with_barrier_obligations() {
        // The incremental collector conservatively retains both overwritten
        // and newly installed references through this cycle. Give the STW
        // reference those obligations as additional roots. A second cycle
        // must agree on the final graph alone.
        for budget in 0..=6 {
            let mut span = [[0; 3]; 8];
            let mut reference_span = [[0; 3]; 8];
            let mut heap = Heap::new(&mut span, 1).unwrap();
            let mut reference = Heap::new(&mut reference_span, 2).unwrap();
            fn graph(heap: &mut Heap<'_, 8, 3>) -> [Allocation; 7] {
                let nodes = core::array::from_fn(|_| heap.allocate(NODE).unwrap());
                let [root, old, child, _, _, dead, _] = nodes;
                heap.link_interior(root, 0, Some((old, 23))).unwrap();
                heap.link(old, 2, Some(child)).unwrap();
                heap.link(child, 0, Some(old)).unwrap();
                heap.scalar(root, 1, heap.address(dead).unwrap()).unwrap();
                nodes
            }
            let objects = graph(&mut heap);
            let refs = graph(&mut reference);
            let [root, old, _, next, last, dead, tail] = objects;
            let start = heap.address(root).unwrap() + 7;
            let end = heap.address(last).unwrap() + 23;
            let mut m = heap.begin_mark(&[0, start, start]).unwrap();
            assert_eq!(m.color(root), Ok(Gray));
            assert_eq!(m.step(budget), Ok(budget.min(3)));
            assert_eq!(m.color(next), Ok(White));
            assert_eq!(m.color(dead), Ok(White));
            m.link_interior(root, 0, Some((next, 3))).unwrap();
            assert_ne!(m.color(old), Ok(White));
            assert_eq!(m.color(next), Ok(Gray));
            let fresh = m.allocate(NODE).unwrap();
            assert_eq!(m.color(fresh), Ok(Black));
            m.link(fresh, 2, Some(tail)).unwrap();
            assert_eq!(m.color(tail), Ok(Gray));
            assert_eq!(m.allocate(NODE), Err(Error::Capacity));
            m.step(budget).unwrap();
            assert_eq!(m.finish(&[start, end]), Ok(1));
            let fresh_ref = reference.allocate(NODE).unwrap();
            reference
                .link_interior(refs[0], 0, Some((refs[3], 3)))
                .unwrap();
            reference.link(fresh_ref, 2, Some(refs[6])).unwrap();
            let [a, b, c, d] =
                [refs[0], refs[1], refs[4], fresh_ref].map(|x| reference.address(x).unwrap());
            assert_eq!(reference.sweep(&[a, b, c, d]), Ok(1));
            for (x, y) in objects.into_iter().zip(refs) {
                assert_eq!(heap.read(x).is_ok(), reference.read(y).is_ok());
            }
            assert_eq!(heap.read(dead), Err(Error::Stale));
            assert_eq!(heap.begin_mark(&[start, end]).unwrap().finish(&[]), Ok(4));
            assert_eq!(reference.sweep(&[a, c]), Ok(4));
            for (x, y) in objects.into_iter().zip(refs) {
                assert_eq!(heap.read(x).is_ok(), reference.read(y).is_ok());
            }
            assert_eq!(heap.read(fresh), Err(Error::Stale));
        }
    }

    #[test]
    fn typed_operations_shade_only_pointer_slots_and_check_expected_identity() {
        let mut span = [[0; 3]; 8];
        let mut h = Heap::new(&mut span, 1).unwrap();
        let [dst, src, old, next, scalar, other, spare] =
            core::array::from_fn(|_| h.allocate(NODE).unwrap());
        let wrong = h.allocate(OTHER).unwrap();
        h.link(dst, 0, Some(old)).unwrap();
        h.link_interior(src, 2, Some((next, 5))).unwrap();
        let bits = h.address(scalar).unwrap();
        h.scalar(src, 1, bits).unwrap();
        let mut m = h.begin_mark(&[]).unwrap();
        assert_eq!(m.copy(dst, wrong), Err(Error::Layout));
        assert_eq!(
            m.replace_pointer(dst, 1, None, Some((spare, 0))),
            Err(Error::Layout)
        );
        assert_eq!(m.replace_pointer(dst, 0, None, Some((spare, 0))), Ok(false));
        assert_eq!(m.color(old), Ok(White));
        assert_eq!(m.color(spare), Ok(White));
        assert_eq!(
            m.link_interior(dst, 0, Some((old, 24))),
            Err(Error::Pointer)
        );
        assert_eq!(m.scalar(dst, 2, bits), Err(Error::Layout));
        m.copy(dst, src).unwrap();
        assert_eq!(m.heap().read(dst), m.heap().read(src));
        assert_eq!(m.color(old), Ok(Gray));
        assert_eq!(m.color(next), Ok(Gray));
        assert_eq!(m.color(scalar), Ok(White));
        assert_eq!(
            m.replace_pointer(dst, 2, Some((next, 0)), Some((other, 4))),
            Ok(false)
        );
        assert_eq!(m.color(other), Ok(White));
        assert_eq!(
            m.replace_pointer(dst, 2, Some((next, 5)), Some((other, 4))),
            Ok(true)
        );
        assert_eq!(m.color(other), Ok(Gray));
        m.clear(dst).unwrap();
        assert_eq!(m.heap().read(dst), Ok([0; 3]));
        assert_eq!(m.finish(&[]), Ok(5));
        let reused = h.allocate(NODE).unwrap();
        let mut m = h.begin_mark(&[]).unwrap();
        assert_eq!(
            m.replace_pointer(reused, 0, Some((dst, 0)), None),
            Err(Error::Stale)
        );
        assert_eq!(m.link(reused, 0, Some(dst)), Err(Error::Stale));
        assert_eq!(m.heap().read(reused), Ok([0; 3]));
        m.cancel();
    }

    #[test]
    fn invalid_edges_poison_tracing_without_partial_release_or_copy() {
        let mut span = [[0; 3]; 4];
        let mut h = Heap::new(&mut span, 1).unwrap();
        let [dst, src, old] = core::array::from_fn(|_| h.allocate(NODE).unwrap());
        h.link(dst, 0, Some(old)).unwrap();
        let address = h.address(src).unwrap();
        let hole = h.address(old).unwrap() + 24;
        let before = h.read(dst).unwrap();
        // Simulate corrupt unmanaged input in the last pointer slot.
        h.span[src.slot].set([0, 99, hole]);
        assert!(matches!(h.begin_mark(&[hole]), Err(Error::Pointer)));
        let mut m = h.begin_mark(&[address]).unwrap();
        assert_eq!(m.step(1), Err(Error::Pointer));
        assert_eq!(m.allocate(NODE), Err(Error::State));
        assert_eq!(m.finish(&[]), Err(Error::State));
        let mut m = h.begin_mark(&[]).unwrap();
        assert_eq!(m.copy(dst, src), Err(Error::Pointer));
        assert_eq!(m.finish(&[]), Err(Error::State));
        assert_eq!(h.read(dst), Ok(before));
        assert_eq!(h.begin_mark(&[]).unwrap().finish(&[]), Err(Error::Pointer));
        assert_eq!(h.live_count(), 3);
        assert_eq!(h.read(src), Ok([0, 99, hole]));
        h.span[src.slot].set([0; 3]);
        assert_eq!(
            h.begin_mark(&[]).unwrap().finish(&[u64::MAX]),
            Err(Error::Pointer)
        );
        assert_eq!(h.live_count(), 3);
    }

    #[test]
    fn cancellation_preserves_writes_and_exhaustive_gray_frontier() {
        let mut span = [[0; 3]; 4];
        let mut h = Heap::new(&mut span, 1).unwrap();
        let [a, b, c, d] = core::array::from_fn(|_| h.allocate(NODE).unwrap());
        let roots = [a, b, c, d].map(|x| h.address(x).unwrap());
        let mut m = h.begin_mark(&roots).unwrap();
        for root in roots {
            m.barrier(root, root).unwrap();
        }
        assert_eq!(m.step(usize::MAX), Ok(4));
        assert_eq!(m.step(1), Ok(0));
        m.scalar(a, 1, 42).unwrap();
        m.link(c, 2, Some(d)).unwrap();
        m.cancel();
        assert_eq!(h.read(a), Ok([0, 42, 0]));
        assert_eq!(h.live_count(), 4);
        let mut m = h.begin_mark(&[]).unwrap();
        m.clear(c).unwrap();
        assert_eq!(m.color(d), Ok(Gray));
        m.barrier(roots[0], roots[1]).unwrap();
        assert_eq!(m.finish(&[]), Ok(1));
        let fresh = h.allocate(NODE).unwrap();
        assert_eq!(h.address(fresh), Ok(roots[2]));
        assert_eq!(h.read(fresh), Ok([0; 3]));
        assert_eq!(h.read(c), Err(Error::Stale));
    }
}
