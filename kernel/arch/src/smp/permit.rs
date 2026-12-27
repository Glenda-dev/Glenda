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
    active: [u64; 64],
    next: u64,
}
impl Owners {
    pub const fn new() -> Self {
        Self {
            active: [0; 64],
            next: 0,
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
            || self.active[slot - 1] != 0
        {
            return Err("unavailable user context");
        }
        self.next = self.next.checked_add(1).ok_or("user decision overflow")?;
        self.active[slot - 1] = self.next;
        Ok(Permit {
            slot,
            tid,
            root,
            cpu,
            deadline,
            decision: self.next,
        })
    }
    pub fn owns(&self, p: Permit) -> bool {
        (1..=64).contains(&p.slot) && p.decision != 0 && self.active[p.slot - 1] == p.decision
    }

    pub fn cancel(&mut self, slot: usize) {
        self.active[slot - 1] = 0;
    }

    pub fn collect(&mut self, issued: Permit, receipt: Permit) -> Result<(), &'static str> {
        if issued != receipt || !self.owns(issued) {
            return Err("unmatched user receipt");
        }
        self.active[issued.slot - 1] = 0;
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
        o.next = u64::MAX;
        assert!(o.issue(1, 1, 1, 1, 1).is_err());
    }
}
