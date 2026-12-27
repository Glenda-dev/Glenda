//! One terminal receipt per execution. Per-CPU cursors consume immutable
//! decisions. Any CPU can issue or retire a lease under the policy lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Permit {
    pub slot: usize,
    pub tid: u64,
    pub root: u64,
    pub cpu: usize,
    pub decision: u64,
    pub deadline: u64,
}

#[derive(Default)]
pub(crate) struct Cursor {
    last: u64,
}
impl Cursor {
    pub fn admit(&mut self, cpu: usize, p: Permit) -> Result<(), &'static str> {
        if p.cpu != cpu
            || p.slot == 0
            || p.slot > 64
            || p.tid == 0
            || p.root == 0
            || p.deadline == 0
            || p.decision <= self.last
        {
            return Err("invalid or stale user permit");
        }
        self.last = p.decision;
        Ok(())
    }
}

pub(crate) struct Owners {
    active: [Option<Permit>; 64],
    next: [u64; 256],
}
impl Owners {
    pub const fn new() -> Self {
        Self {
            active: [None; 64],
            next: [0; 256],
        }
    }
    pub fn issue(
        &mut self,
        slot: usize,
        tid: u64,
        root: u64,
        cpu: usize,
        deadline: u64,
    ) -> Result<Permit, &'static str> {
        if !(1..=64).contains(&slot)
            || tid == 0
            || root == 0
            || deadline == 0
            || cpu >= self.next.len()
            || self.active[slot - 1].is_some()
        {
            return Err("unavailable user context");
        }
        // Independent producer sequences. Keep the logical CPU in the
        // low byte for replay diagnostics, never a global enqueue cursor.
        let next = self.next[cpu]
            .checked_add(1)
            .filter(|&v| v <= u64::MAX >> 8)
            .ok_or("user decision overflow")?;
        self.next[cpu] = next;
        let grant = Permit {
            slot,
            tid,
            root,
            cpu,
            deadline,
            decision: next << 8 | cpu as u64,
        };
        self.active[slot - 1] = Some(grant);
        Ok(grant)
    }
    #[cfg(debug_assertions)]
    pub fn current(&self, slot: usize) -> Option<Permit> {
        self.active[slot - 1]
    }
    pub fn owns(&self, p: Permit) -> bool {
        (1..=64).contains(&p.slot) && self.active[p.slot - 1] == Some(p)
    }
    pub fn cancel(&mut self, slot: usize) {
        self.active[slot - 1] = None;
    }

    pub fn collect(&mut self, issued: Permit, receipt: Permit) -> Result<(), &'static str> {
        if issued != receipt || !self.owns(issued) {
            return Err("unmatched user receipt");
        }
        self.active[issued.slot - 1] = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_owner_and_one_receipt() {
        let mut o = Owners::new();
        let mut c = Cursor::default();
        let p = o.issue(64, 5, 4096, 2, 100).unwrap();
        assert!(o.issue(64, 5, 4096, 1, 100).is_err());
        assert!(c.admit(1, p).is_err());
        c.admit(2, p).unwrap();
        assert!(c.admit(2, p).is_err());
        assert!(o.collect(p, Permit { root: 8192, ..p }).is_err());
        o.collect(p, p).unwrap();
        assert!(o.collect(p, p).is_err());
        let q = o.issue(64, 6, 4096, 2, 100).unwrap();
        assert!(o.collect(q, p).is_err());
        assert!(o.collect(p, p).is_err());
        c.admit(2, q).unwrap();
        o.collect(q, q).unwrap();
    }
    #[test]
    fn delayed_after_reuse_and_wrong_cpu() {
        let mut o = Owners::new();
        let g = o.issue(1, 3, 4096, 2, 80).unwrap();
        o.cancel(1);
        let h = o.issue(1, 3, 4096, 66, 80).unwrap();
        assert_ne!(g.decision, h.decision);
        assert!(o.collect(g, g).is_err());
        let replaced = Permit { cpu: 2, ..h };
        assert!(o.collect(replaced, replaced).is_err());
        assert!(o.owns(h));
        assert_eq!(o.collect(h, h), Ok(()));
        assert!(o.issue(1, 3, 4096, 256, 80).is_err());
    }
    #[test]
    fn reject_invalid_grants() {
        let mut o = Owners::new();
        for (slot, tid, root, qty) in [
            (0, 1, 1, 1),
            (65, 1, 1, 1),
            (1, 0, 1, 1),
            (1, 1, 0, 1),
            (1, 1, 1, 0),
        ] {
            assert!(o.issue(slot, tid, root, 1, qty).is_err());
        }
        o.next[1] = u64::MAX;
        assert!(o.issue(1, 1, 1, 1, 1).is_err());
    }
}
