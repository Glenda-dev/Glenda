//! A directly indexed CSpace leaf and its charged provenance records.
//! Callers hold the space exclusively through check and commit. A lease can
//! outlive that critical section, but cannot be used to admit new work.

mod endpoint;
pub use endpoint::{EndpointAccess, EndpointClient, EndpointLease};

use crate::invoke::{BAD_HANDLE, DENIED, INVALID};

pub const STALE: i64 = -6;
pub const NO_RESOURCE: i64 = -9;
pub const BUSY: i64 = -10;
pub const AGAIN: i64 = -11;
pub const REVOKED: i64 = -14;
pub const EXHAUSTED: i64 = -22;

const DUP: u64 = 2;
const REV: u64 = 8;
const CTL: u64 = 16;
const RECV: u64 = 1 << 11;
const BIND: u64 = 1 << 15;
const ENDPOINT: u16 = 6;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct View {
    pub oid: u64,
    pub ty: u16,
    pub rights: u64,
    pub tag: u64,
    pub branch: u64,
}

#[derive(Clone, Copy)]
struct Node {
    view: View,
    parent: Option<usize>,
    permanent: bool,
    closed: bool,
    handle: Option<u64>,
}

#[derive(Clone, Copy)]
struct Slot {
    last: u64,
    node: Option<usize>,
}

#[derive(Clone, Copy)]
struct Use {
    id: u64,
    node: usize,
    rights: u64,
}

#[derive(Clone, Copy)]
struct Ticket {
    id: u64,
    subject: u64,
    node: usize,
    // Zero denotes branch closure. A nonzero mask is a local restriction.
    removed: u64,
    done: bool,
}

/// The small-space layout in §16.2. Node storage is separate so that closing
/// an intermediate handle cannot cut a live child's path to its ancestors.
pub struct Space<const N: usize> {
    partition: u64,
    instance: u64,
    slots: [Slot; N],
    nodes: [Option<Node>; N],
    uses: [Option<Use>; N],
    tickets: [Option<Ticket>; N],
    sequence: u64,
}

impl<const N: usize> Space<N> {
    pub const fn new(partition: u64) -> Self {
        assert!(N != 0 && N <= 256 && partition != 0);
        Self {
            partition,
            instance: 0,
            slots: [Slot {
                last: 0,
                node: None,
            }; N],
            nodes: [None; N],
            uses: [None; N],
            tickets: [None; N],
            sequence: 0,
        }
    }

    pub fn partition(&self) -> u64 {
        self.partition
    }

    fn index(h: u64) -> usize {
        h as usize & (N.next_power_of_two() - 1)
    }

    fn next(&mut self) -> Result<u64, i64> {
        self.sequence = self.sequence.checked_add(1).ok_or(EXHAUSTED)?;
        Ok(self.sequence)
    }

    /// Install a root from a validated grant or Retype commit. This is not
    /// reachable as a method on a user-supplied CSpace handle.
    pub fn install(
        &mut self,
        h: u64,
        oid: u64,
        ty: u16,
        rights: u64,
        permanent: bool,
    ) -> Result<(), i64> {
        if h == 0 || oid == 0 || !(1..=9).contains(&ty) || rights == 0 || rights >> 20 != 0 {
            return Err(INVALID);
        }
        self.insert(
            h,
            Node {
                view: View {
                    oid,
                    ty,
                    rights,
                    tag: 0,
                    branch: 0,
                },
                parent: None,
                permanent,
                closed: false,
                handle: Some(h),
            },
        )
    }

    fn insert(&mut self, h: u64, mut node: Node) -> Result<(), i64> {
        let slot = self.slots.get(Self::index(h)).ok_or(INVALID)?;
        if slot.node.is_some() {
            return Err(BUSY);
        }
        if h <= slot.last {
            return Err(STALE);
        }
        let n = self
            .nodes
            .iter()
            .position(Option::is_none)
            .ok_or(NO_RESOURCE)?;
        node.view.branch = self.next()?;
        self.nodes[n] = Some(node);
        self.slots[Self::index(h)] = Slot {
            last: h,
            node: Some(n),
        };
        Ok(())
    }

    fn node(&self, i: usize) -> &Node {
        self.nodes[i].as_ref().expect("retained source")
    }

    fn resolve(&self, h: u64) -> Result<usize, i64> {
        let slot = self
            .slots
            .get(Self::index(h))
            .filter(|s| s.last == h)
            .ok_or(BAD_HANDLE)?;
        let n = slot.node.ok_or(BAD_HANDLE)?;
        self.check_sources(n)
    }

    fn check_sources(&self, n: usize) -> Result<usize, i64> {
        let mut chain = Some(n);
        while let Some(i) = chain {
            let node = self.node(i);
            if node.closed {
                return Err(REVOKED);
            }
            chain = node.parent;
        }
        Ok(n)
    }

    fn below(&self, mut node: usize, root: usize) -> bool {
        while node != root {
            let Some(parent) = self.node(node).parent else {
                return false;
            };
            node = parent;
        }
        true
    }

    pub fn lookup(&self, h: u64) -> Result<View, i64> {
        Ok(self.node(self.resolve(h)?).view)
    }

    pub fn derive(&mut self, h: u64, rights: u64, tag: u64) -> Result<u64, i64> {
        self.derive_at(h, rights, tag, None)
    }

    /// A trusted constructor can assign a documented initial handle. Keep all
    /// the same parent, rights, tag and slot generation checks as a user Dup.
    pub(crate) fn derive_at(
        &mut self,
        h: u64,
        rights: u64,
        tag: u64,
        target: Option<u64>,
    ) -> Result<u64, i64> {
        let n = self.resolve(h)?;
        let node = self.node(n);
        let view = node.view;
        if rights == 0 || rights >> 20 != 0 || (view.ty != ENDPOINT && tag != 0) {
            return Err(INVALID);
        }
        if (rights | DUP) & !view.rights != 0
            || (view.tag != 0 && view.tag != tag)
            || (tag != 0
                && (rights & (CTL | RECV | BIND) != 0
                    || (view.tag == 0 && (view.rights & CTL == 0 || node.parent.is_some()))))
        {
            return Err(DENIED);
        }
        let child = match target {
            Some(0) => return Err(INVALID),
            Some(h) => h,
            None => self.free_handle()?,
        };
        self.insert(
            child,
            Node {
                view: View {
                    rights,
                    tag,
                    ..view
                },
                parent: Some(n),
                permanent: false,
                closed: false,
                handle: Some(child),
            },
        )?;
        Ok(child)
    }

    pub(crate) fn retained(&self, oid: u64) -> bool {
        self.nodes.iter().flatten().any(|node| node.view.oid == oid)
    }

    pub(crate) fn other_with(&self, oid: u64, except: u64, right: u64) -> bool {
        self.nodes.iter().flatten().any(|node| {
            node.view.oid == oid
                && node.view.rights & right != 0
                && node
                    .handle
                    .is_some_and(|h| h != except && self.resolve(h).is_ok())
        })
    }

    pub(crate) fn free_handle(&self) -> Result<u64, i64> {
        let stride = N.next_power_of_two() as u64;
        let mut error = NO_RESOURCE;
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.node.is_some() {
                continue;
            }
            let Some(child) = (if slot.last == 0 && index != 0 {
                Some(index as u64)
            } else {
                slot.last.checked_add(stride)
            }) else {
                error = EXHAUSTED;
                continue;
            };
            return Ok(child);
        }
        Err(error)
    }

    /// The returned id owns a single in-flight reference. Completing it never
    /// needs the original slot, which may already have been closed and reused.
    pub fn admit(&mut self, h: u64, rights: u64) -> Result<u64, i64> {
        let node = self.resolve(h)?;
        self.admit_node(node, rights)
    }

    fn admit_node(&mut self, node: usize, rights: u64) -> Result<u64, i64> {
        if rights == 0 || rights & !self.node(node).view.rights != 0 {
            return Err(DENIED);
        }
        let pos = self
            .uses
            .iter()
            .position(Option::is_none)
            .ok_or(NO_RESOURCE)?;
        let id = self.next()?;
        self.uses[pos] = Some(Use { id, node, rights });
        Ok(id)
    }

    pub fn complete(&mut self, id: u64) -> Result<(), i64> {
        let item = self
            .uses
            .iter_mut()
            .find(|u| u.is_some_and(|v| v.id == id))
            .ok_or(STALE)?;
        let node = item.take().ok_or(STALE)?.node;
        self.collect(node);
        Ok(())
    }

    fn detach(&mut self, n: usize) {
        if let Some(h) = self.nodes[n].as_mut().and_then(|node| node.handle.take()) {
            self.slots[Self::index(h)].node = None;
        }
    }

    fn collect(&mut self, mut n: usize) {
        while let Some(node) = self.nodes[n] {
            if node.handle.is_some()
                || self.nodes.iter().flatten().any(|v| v.parent == Some(n))
                || self.uses.iter().flatten().any(|v| v.node == n)
                || self
                    .tickets
                    .iter()
                    .flatten()
                    .any(|t| !t.done && t.node == n)
            {
                break;
            }
            self.nodes[n] = None;
            let Some(parent) = node.parent else { break };
            n = parent;
        }
    }

    pub fn close(&mut self, h: u64) -> Result<(), i64> {
        let n = self.resolve(h)?;
        if self.node(n).permanent {
            return Err(BUSY);
        }
        self.detach(n);
        self.collect(n);
        Ok(())
    }

    fn reserve(&mut self, subject: u64, node: usize, removed: u64) -> Result<u64, i64> {
        if subject == 0 {
            return Err(INVALID);
        }
        if self
            .tickets
            .iter()
            .flatten()
            .any(|t| !t.done && (node == t.node || (removed == 0 && self.below(t.node, node))))
        {
            return Err(BUSY);
        }
        let pos = self
            .tickets
            .iter()
            .position(Option::is_none)
            .ok_or(NO_RESOURCE)?;
        let id = self.next()?;
        self.tickets[pos] = Some(Ticket {
            id,
            subject,
            node,
            removed,
            done: false,
        });
        Ok(id)
    }

    pub fn revoke(&mut self, subject: u64, h: u64) -> Result<u64, i64> {
        let n = self.resolve(h)?;
        if self.node(n).view.rights & REV == 0 {
            return Err(DENIED);
        }
        if self.node(n).permanent {
            return Err(BUSY);
        }
        let id = self.reserve(subject, n, 0)?;
        self.nodes[n].as_mut().expect("reserved").closed = true;
        Ok(id)
    }

    pub fn restrict(&mut self, subject: u64, h: u64, mask: u64) -> Result<u64, i64> {
        let n = self.resolve(h)?;
        let current = self.node(n).view.rights;
        if mask == 0 || mask == current || mask >> 20 != 0 {
            return Err(INVALID);
        }
        if mask & !current != 0 {
            return Err(DENIED);
        }
        if self.node(n).permanent && (current & !mask & CTL != 0) {
            return Err(BUSY);
        }
        let id = self.reserve(subject, n, current & !mask)?;
        self.nodes[n].as_mut().expect("reserved").view.rights = mask;
        Ok(id)
    }

    /// Drive software drain. All external uses must retain their leases until
    /// actual acknowledgement, including device and remote CPU invalidation.
    pub fn progress(&mut self, subject: u64, id: u64) -> Result<(), i64> {
        let pos = self
            .tickets
            .iter()
            .position(|x| x.is_some_and(|t| t.id == id && t.subject == subject))
            .ok_or(STALE)?;
        let t = self.tickets[pos].ok_or(STALE)?;
        if t.done {
            return Ok(());
        }
        if self.uses.iter().flatten().any(|u| {
            if t.removed == 0 {
                self.below(u.node, t.node)
            } else {
                u.node == t.node && u.rights & t.removed != 0
            }
        }) {
            return Err(AGAIN);
        }
        if t.removed == 0 {
            for i in 0..N {
                if self.nodes[i].is_some() && self.below(i, t.node) {
                    self.detach(i);
                    self.collect(i);
                }
            }
        }
        self.tickets[pos] = Some(Ticket { done: true, ..t });
        self.collect(t.node);
        Ok(())
    }

    pub fn finish(&mut self, subject: u64, id: u64) -> Result<(), i64> {
        self.progress(subject, id)?;
        let ticket = self
            .tickets
            .iter_mut()
            .find(|x| x.is_some_and(|t| t.id == id))
            .ok_or(STALE)?;
        *ticket = None;
        Ok(())
    }
}

/// Exercise software drain before allowing a first user trap on either ISA.
pub fn exercise() -> Result<(), i64> {
    let mut space = Space::<8>::new(1);
    space.install(0x42, 42, 2, 1 | DUP | REV, true)?;
    let h = space.derive(0x42, 1 | DUP | REV, 0)?;
    let child = space.derive(h, 1, 0)?;
    let lease = space.admit(child, 1)?;
    let ticket = space.revoke(1, h)?;
    if space.lookup(child) != Err(REVOKED) || space.finish(1, ticket) != Err(AGAIN) {
        return Err(INVALID);
    }
    space.complete(lease)?;
    space.finish(1, ticket)?;
    if space.finish(1, ticket) != Err(STALE) || space.lookup(child) != Err(BAD_HANDLE) {
        return Err(INVALID);
    }
    space.lookup(0x42)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_exercise_and_closed_intermediate_do_not_break_provenance() {
        exercise().unwrap();
        let mut s = Space::<20>::new(1);
        s.install(1, 100, 2, 11, false).unwrap();
        let ancestor = s.derive(1, 11, 0).unwrap();
        let mut parent = ancestor;
        for _ in 0..12 {
            let h = s.derive(parent, 11, 0).unwrap();
            if parent != ancestor {
                s.close(parent).unwrap();
            }
            parent = h;
        }
        let lease = s.admit(parent, 1).unwrap();
        let id = s.revoke(8, ancestor).unwrap();
        assert_eq!(s.admit(parent, 1), Err(REVOKED));
        assert_eq!(s.progress(9, id), Err(STALE));
        assert_eq!(s.progress(8, id), Err(AGAIN));
        assert!(s.lookup(1).is_ok());
        s.complete(lease).unwrap();
        assert_eq!(s.complete(lease), Err(STALE));
        s.progress(8, id).unwrap();
        s.progress(8, id).unwrap();
        s.finish(8, id).unwrap();
        assert_eq!(s.nodes.iter().flatten().count(), 1);
    }

    #[test]
    fn restrict_is_local_and_waits_only_on_removed_rights() {
        let mut s = Space::<4>::new(1);
        s.install(1, 3, 2, 35, false).unwrap();
        let child = s.derive(1, 33, 0).unwrap();
        let read = s.admit(1, 32).unwrap();
        let query = s.admit(1, 1).unwrap();
        let id = s.restrict(1, 1, 1).unwrap();
        assert_eq!(s.admit(1, 32), Err(DENIED));
        assert_eq!(s.restrict(1, 1, 1), Err(INVALID));
        let other = s.admit(child, 32).unwrap();
        assert_eq!(s.finish(1, id), Err(AGAIN));
        s.complete(read).unwrap();
        s.finish(1, id).unwrap();
        s.complete(query).unwrap();
        s.complete(other).unwrap();
        s.close(1).unwrap();
        assert_eq!(s.lookup(child).unwrap().rights, 33);
        assert_eq!(s.install(1, 5, 2, 1, false), Err(STALE));
        s.install(5, 5, 2, 1, false).unwrap();
        assert_eq!(s.lookup(1), Err(BAD_HANDLE));
    }

    #[test]
    fn endpoint_session_tags_are_immutable() {
        let mut s = Space::<8>::new(1);
        s.install(1, 33, 6, 31 | RECV | BIND, false).unwrap();
        let plain = s.derive(1, 31, 0).unwrap();
        assert_eq!(s.derive(plain, 1, 9), Err(DENIED));
        for mask in [CTL, RECV, BIND] {
            assert_eq!(s.derive(1, mask, 9), Err(DENIED));
        }
        let session = s.derive(1, 3, 9).unwrap();
        for tag in [0, 8] {
            assert_eq!(s.derive(session, 1, tag), Err(DENIED));
        }
        let child = s.derive(session, 1, 9).unwrap();
        assert_eq!(s.lookup(child).unwrap().tag, 9);
    }

    #[test]
    fn record_pressure_and_exhaustion_fail_before_commit() {
        let mut s = Space::<2>::new(1);
        s.install(1, 1, 2, 15, false).unwrap();
        for mask in [11, 9] {
            let id = s.restrict(1, 1, mask).unwrap();
            s.progress(1, id).unwrap();
        }
        assert_eq!(s.revoke(1, 1), Err(NO_RESOURCE));
        assert_eq!(s.lookup(1).unwrap().rights, 9);
        s.sequence = u64::MAX;
        assert_eq!(s.admit(1, 1), Err(EXHAUSTED));
        assert!(s.uses.iter().all(Option::is_none));
    }
}
