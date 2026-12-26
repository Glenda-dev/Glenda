//! Bounded references to byte ranges on the original stage-2 leaves.
//! The root owner serializes acquisition with the PTE walk. Ordinary
//! replacement must wait for references. Forced revocation poisons all
//! later uses, including a remap at the same GPA, until the loan drains.
use super::*;

#[derive(Clone, Copy)]
struct Span {
    base: u64,
    end: u64,
    map: u64,
    write: bool,
}
impl Span {
    const EMPTY: Self = Self {
        base: 0,
        end: 0,
        map: 0,
        write: false,
    };
}

pub struct Loan<const N: usize> {
    spans: [Span; N],
    used: usize,
    vm: u64,
    binding: u64,
    generation: u64,
    revoked: bool,
}
impl<const N: usize> Loan<N> {
    pub const fn empty() -> Self {
        Self {
            spans: [Span::EMPTY; N],
            used: 0,
            vm: 0,
            binding: 0,
            generation: 0,
            revoked: false,
        }
    }
    pub fn acquire(&mut self, vm: &Vm, binding: u64, generation: u64) -> Result<(), i64> {
        vm.accepting()?;
        if binding == 0 || generation == 0 {
            return Err(INVALID);
        }
        if self.vm != 0 {
            return Err(BUSY);
        }
        self.vm = vm.oid;
        self.binding = binding;
        self.generation = generation;
        self.revoked = false;
        Ok(())
    }
    pub fn active(&self) -> bool {
        self.vm != 0
    }
    pub fn references(&self, vm: u64, map: u64) -> bool {
        self.vm == vm && self.spans[..self.used].iter().any(|s| s.map == map)
    }
    pub fn revoke(&mut self, vm: u64, map: u64) -> bool {
        if !self.references(vm, map) {
            return false;
        }
        self.revoked = true;
        true
    }
    pub fn current(&self, vm: u64, binding: u64, generation: u64) -> Result<(), i64> {
        if self.revoked
            || vm == 0
            || (self.vm, self.binding, self.generation) != (vm, binding, generation)
        {
            return Err(STALE);
        }
        Ok(())
    }
    pub fn overlaps(&self, base: u64, end: u64) -> bool {
        self.spans[..self.used]
            .iter()
            .any(|s| base < s.end && s.base < end)
    }
    /// Validate the complete range before committing any of its pins.
    pub fn append(
        &mut self,
        vm: &Vm,
        mut base: u64,
        bytes: u64,
        write: bool,
        mut resolve: impl FnMut(u64) -> Result<Leaf, i64>,
    ) -> Result<(), i64> {
        self.current(vm.oid, self.binding, self.generation)?;
        let end = base.checked_add(bytes).filter(|e| *e > base).ok_or(RANGE)?;
        if self.overlaps(base, end) {
            return Err(DENIED);
        }
        let mut used = self.used;
        while base < end {
            let leaf = resolve(base)?;
            vm.check_leaf(leaf)?;
            let limit = (leaf.base + leaf.bytes).min(end);
            if base < leaf.base || base >= limit || leaf.rights & (if write { 64 } else { 32 }) == 0
            {
                return Err(DENIED);
            }
            let slot = self.spans.get_mut(used).ok_or(EXHAUSTED)?;
            *slot = Span {
                base,
                end: limit,
                map: leaf.map_id,
                write,
            };
            base = limit;
            used += 1;
        }
        self.used = used;
        Ok(())
    }
    /// No lookup of a replacement grants permission. The pinned map ID
    /// must match the one still installed for this exact transfer.
    pub fn check(&self, leaf: Leaf, base: u64, bytes: u64, write: bool) -> Result<(), i64> {
        self.current(leaf.vm, self.binding, self.generation)?;
        let end = base.checked_add(bytes).filter(|e| *e > base).ok_or(RANGE)?;
        let span = self.spans[..self.used]
            .iter()
            .find(|s| s.base <= base && end <= s.end && s.write == write)
            .ok_or(DENIED)?;
        if span.map != leaf.map_id || leaf.invalidating {
            return Err(STALE);
        }
        Ok(())
    }
    /// Cleanup may release a revoked request, but never its successor.
    pub fn release(&mut self, vm: u64, binding: u64, generation: u64) -> Result<(), i64> {
        if vm == 0 || (self.vm, self.binding, self.generation) != (vm, binding, generation) {
            return Err(STALE);
        }
        self.vm = 0;
        self.used = 0;
        Ok(())
    }
}
