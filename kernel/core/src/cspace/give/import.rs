//! Managed cross-partition Endpoint SEND. Only the protected manager
//! owning both spaces may drive these transitions. The target never
//! exposes a local handle to another space as a usable capability.
use super::*;
const IMPORT: u64 = 1 << 18;
const Q: u64 = 1;

#[derive(Clone, Copy)]
struct Entry {
    h: u64,
    branch: u64,
    source: usize,
    oid: u64,
    tag: u64,
    deadline: u64,
}
#[derive(Clone, Copy)]
struct Delivery {
    grant: Installed,
    dependency: u64,
    branch: u64,
    deadline: u64,
}
pub struct ImportDomain<const N: usize, const I: usize> {
    target: Target<N>,
    authority: Option<(u64, u64)>,
    entries: [Option<Entry>; I],
    deliveries: [Option<Delivery>; N],
    now: u64,
}
/// A unique in-flight operation pins both branch trees and the local
/// reference. Completion must not resolve the initiating handles again.
pub struct ImportedSend {
    issuer: u64,
    target: u64,
    source: u64,
    dependency: u64,
    local: u64,
    used: bool,
    partition: u64,
    principal: u64,
    handle: u64,
    view: View,
}
impl ImportedSend {
    pub(crate) fn authorize<const N: usize>(
        &mut self,
        s: &Space<N>,
        principal: u64,
        oid: u64,
    ) -> Result<(u64, u64), i64> {
        if self.used
            || s.identity() != self.target
            || self.principal != principal
            || self.view.oid != oid
            || self.view != s.lookup(self.handle)?
            || self.partition == s.partition()
            || !s
                .uses
                .iter()
                .flatten()
                .any(|u| u.id == self.local && u.rights == SEND && s.node(u.node).view == self.view)
        {
            return Err(DENIED);
        }
        self.used = true;
        Ok((self.partition, self.handle))
    }

    pub fn view(&self) -> View {
        self.view
    }
}

impl<const N: usize, const I: usize> ImportDomain<N, I> {
    /// Constructed only by the protected partition allocator. Partition,
    /// owner principal and tick values are never taken from a wire argument.
    pub fn new(partition: u64) -> Result<Self, i64> {
        if partition == 0 || N == 0 || N > 256 || I == 0 || I > 256 {
            return Err(INVALID);
        }
        Ok(Self {
            target: Target::create(partition)?,
            authority: None,
            entries: [None; I],
            deliveries: [None; N],
            now: 0,
        })
    }
    pub fn identity(&self) -> u64 {
        self.target.id()
    }
    fn check<const M: usize>(&self, s: &Space<M>, h: u64, rights: u64) -> Result<(), i64> {
        let v = s.lookup(h)?;
        if v.ty != 4 {
            return Err(WRONG_TYPE);
        }
        if v.oid != self.identity() || v.rights & rights != rights {
            return Err(DENIED);
        }
        Ok(())
    }
    /// Bind the protected management context once. The caller resolves a
    /// partition manager or boot administrator, then proves its authority
    /// with a real IMPORT+CTL grant for precisely this target.
    pub fn bind<const M: usize>(
        &mut self,
        s: &mut Space<M>,
        principal: u64,
        h: u64,
    ) -> Result<(), i64> {
        if self.authority.is_some()
            || principal == 0
            || s.partition() == self.target.space.partition()
        {
            return Err(DENIED);
        }
        self.check(s, h, IMPORT | CTL)?;
        self.authority = Some((s.ensure_instance()?, principal));
        Ok(())
    }
    fn owner<const M: usize>(&self, s: &Space<M>, p: u64) -> Result<(), i64> {
        if self.authority == Some((s.identity(), p)) {
            Ok(())
        } else {
            Err(DENIED)
        }
    }
    fn tick(&mut self, now: u64) -> Result<(), i64> {
        if now < self.now {
            return Err(STALE);
        }
        self.now = now;
        Ok(())
    }
    /// deadline is supervisor policy, absent from the ABI. Zero means no
    /// additional expiry. Only the approved resource type and mask fit here.
    pub fn import<const M: usize>(
        &mut self,
        s: &mut Space<M>,
        p: u64,
        q: Request,
        now: u64,
        deadline: u64,
    ) -> Result<(u64, u64), i64> {
        self.owner(s, p)?;
        self.tick(now)?;
        if q.number != INVOKE || q.method != 0x404 || q.args[3] != 0 {
            return Err(INVALID);
        }
        self.check(s, q.handle, IMPORT | CTL)?;
        if deadline != 0 && deadline <= now {
            return Err(STALE);
        }
        let [h, mask, tag, _] = q.args;
        let source = s.resolve(h)?;
        let n = s.node(source);
        let v = n.view;
        if v.ty != ENDPOINT {
            return Err(WRONG_TYPE);
        }
        if mask != SEND
            || v.rights & (GIVE | SEND) != GIVE | SEND
            || (v.tag != 0 && v.tag != tag)
            || (v.tag == 0 && tag != 0 && (v.rights & CTL == 0 || n.parent.is_some()))
        {
            return Err(DENIED);
        }
        // Closing a permit frees its import quota. Delivered children retain
        // their private dependency and deadline independently of this slot.
        let slot = self
            .entries
            .iter()
            .position(|item| item.is_none_or(|e| s.lookup(e.h).is_err()))
            .ok_or(NO_RESOURCE)?;
        let h = s.free_handle()?;
        s.insert(
            h,
            Node {
                view: View {
                    ty: 4,
                    oid: self.identity(),
                    rights: Q | REV,
                    tag: 0,
                    branch: 0,
                },
                parent: Some(source),
                closed: false,
                permanent: false,
                handle: Some(h),
            },
        )?;
        let branch = s.lookup(h)?.branch;
        self.entries[slot] = Some(Entry {
            h,
            branch,
            source,
            oid: v.oid,
            tag,
            deadline,
        });
        Ok((h, branch))
    }
    pub fn give<const M: usize>(
        &mut self,
        s: &mut Space<M>,
        p: u64,
        q: Request,
        now: u64,
    ) -> Result<(u64, u64), i64> {
        self.owner(s, p)?;
        self.tick(now)?;
        if q.number != INVOKE || q.method != 0x403 {
            return Err(INVALID);
        }
        self.check(s, q.handle, CREATE)?;
        let [h, mask, tag, import] = q.args;
        let e = self
            .entries
            .iter()
            .flatten()
            .find(|e| e.h == import)
            .ok_or(DENIED)?;
        if e.deadline != 0 && now >= e.deadline {
            return Err(STALE);
        }
        let root = s.resolve(import)?;
        let permit = s.node(root).view;
        if permit.ty != 4
            || permit.oid != self.identity()
            || permit.branch != e.branch
            || permit.rights != Q | REV
        {
            return Err(DENIED);
        }
        let n = s.resolve(h)?;
        if mask != SEND || e.tag != tag || s.node(n).view.oid != e.oid || !s.below(n, e.source) {
            return Err(DENIED);
        }
        let slot = self
            .deliveries
            .iter()
            .position(Option::is_none)
            .ok_or(NO_RESOURCE)?;
        // A distinct Q-only dependency carries the import lineage. Neither
        // this child nor the SEND provenance handle is exposed to the caller.
        let dependency = s.free_handle()?;
        s.insert(
            dependency,
            Node {
                view: View {
                    rights: Q,
                    ..permit
                },
                parent: Some(root),
                closed: false,
                permanent: false,
                handle: Some(dependency),
            },
        )?;
        let branch = s.lookup(dependency)?.branch;
        let grant = match self.target.install(s, q) {
            Ok(g) => g,
            Err(err) => {
                s.close(dependency)?;
                return Err(err);
            }
        };
        self.deliveries[slot] = Some(Delivery {
            grant,
            dependency,
            branch,
            deadline: e.deadline,
        });
        Ok(grant.result())
    }
    /// Called under the current partition view after the caller confirms
    /// the resource is still selected. The result is a lease, never an H
    /// into the issuer. A late revocation cannot discard its accounting.
    pub fn admit<const M: usize>(
        &mut self,
        s: &mut Space<M>,
        target: u64,
        h: u64,
        now: u64,
    ) -> Result<ImportedSend, i64> {
        if target != self.identity()
            || !self
                .authority
                .is_some_and(|(owner, _)| owner == s.identity())
        {
            return Err(DENIED);
        }
        self.tick(now)?;
        let d = self
            .deliveries
            .iter()
            .flatten()
            .find(|d| d.grant.handle == h)
            .ok_or(STALE)?;
        if d.deadline != 0 && now >= d.deadline {
            return Err(STALE);
        }
        self.target.validate(s, d.grant)?;
        if s.lookup(d.dependency)?.branch != d.branch {
            return Err(STALE);
        }
        let source = s.admit(d.grant.source, SEND)?;
        let dependency = match s.admit(d.dependency, Q) {
            Ok(v) => v,
            Err(err) => {
                s.complete(source)?;
                return Err(err);
            }
        };
        let local = match self.target.space.admit(h, SEND) {
            Ok(v) => v,
            Err(err) => {
                s.complete(source)?;
                s.complete(dependency)?;
                return Err(err);
            }
        };
        Ok(ImportedSend {
            issuer: s.identity(),
            partition: s.partition(),
            principal: self.authority.ok_or(DENIED)?.1,
            handle: h,
            target,
            source,
            dependency,
            local,
            used: false,
            view: d.grant.view,
        })
    }
    pub(crate) fn verify<const M: usize>(
        &self,
        s: &Space<M>,
        p: u64,
        h: u64,
        branch: u64,
    ) -> Result<(), i64> {
        self.owner(s, p)?;
        let d = self
            .deliveries
            .iter()
            .flatten()
            .find(|d| d.grant.result() == (h, branch))
            .ok_or(STALE)?;
        if d.deadline != 0 && self.now >= d.deadline {
            return Err(STALE);
        }
        self.target.validate(s, d.grant)?;
        if s.lookup(d.dependency)?.branch != d.branch {
            return Err(STALE);
        }
        Ok(())
    }
    /// The closure returns success only after the reply has been consumed.
    /// Indeterminate failures keep the lease pinned in the isolated domain.
    pub(crate) fn send<const M: usize, R>(
        &mut self,
        s: &mut Space<M>,
        h: u64,
        now: u64,
        f: impl FnOnce(&mut Space<N>, &mut ImportedSend) -> Result<R, i64>,
    ) -> Result<R, i64> {
        let mut lease = self.admit(s, self.identity(), h, now)?;
        let result = f(&mut self.target.space, &mut lease)?;
        self.complete(s, &lease)?;
        Ok(result)
    }
    pub fn complete<const M: usize>(
        &mut self,
        s: &mut Space<M>,
        lease: &ImportedSend,
    ) -> Result<(), i64> {
        if lease.target != self.identity() || lease.issuer != s.identity() {
            return Err(DENIED);
        }
        self.target.space.complete(lease.local)?;
        s.complete(lease.dependency)?;
        s.complete(lease.source)
    }
    pub fn withdraw<const M: usize>(
        &mut self,
        s: &mut Space<M>,
        p: u64,
        h: u64,
    ) -> Result<(), i64> {
        self.owner(s, p)?;
        let i = self
            .deliveries
            .iter()
            .position(|d| d.is_some_and(|item| item.grant.handle == h))
            .ok_or(STALE)?;
        let d = self.deliveries[i].ok_or(STALE)?;
        self.target.withdraw(s, d.grant)?;
        if s.lookup(d.dependency).is_ok_and(|v| v.branch == d.branch) {
            s.close(d.dependency)?
        }
        self.deliveries[i] = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: u64 = 17;
    const AUTH: u64 = IMPORT | CTL | CREATE;
    const SOURCE: u64 = GIVE | DUP | SEND | REV | CTL;
    type Domain = ImportDomain<8, 1>;
    fn setup() -> (Space<32>, Domain) {
        let mut s = Space::new(1);
        let mut t = Domain::new(2).unwrap();
        s.install(1, t.identity(), 4, AUTH, false).unwrap();
        s.install(2, 120, 6, SOURCE, false).unwrap();
        s.install(3, 120, 6, SOURCE, false).unwrap();
        s.install(4, t.identity(), 4, CREATE, false).unwrap();
        s.install(5, t.identity(), 4, IMPORT | CTL, false).unwrap();
        s.install(6, 120, 6, SEND, false).unwrap();
        assert_eq!(t.bind(&mut s, P, 4), Err(DENIED));
        t.bind(&mut s, P, 1).unwrap();
        (s, t)
    }
    fn q(method: u64, handle: u64, args: [u64; 4]) -> Request {
        Request {
            number: INVOKE,
            method,
            handle,
            args,
        }
    }
    fn issue() -> Request {
        q(0x404, 1, [2, SEND, 0, 0])
    }
    fn give(h: u64) -> Request {
        q(0x403, 1, [2, SEND, 0, h])
    }
    #[test]
    fn remote_take_requires_one_live_send_through_reply_and_ack() {
        use crate::{
            invoke::Reply,
            ipc::{Channel, Receiver},
        };
        let (mut s, mut t) = setup();
        let (permit, _) = t.import(&mut s, P, issue(), 1, 4).unwrap();
        let (h, _) = t.give(&mut s, P, give(permit), 1).unwrap();
        let mut lease = t.admit(&mut s, t.identity(), h, 3).unwrap();
        let mut receiver = Space::<8>::new(1);
        receiver.install(1, 120, 6, RECV, false).unwrap();
        let r = Receiver {
            space: &receiver,
            h: 1,
            principal: 18,
            instance: 9,
        };
        let mut replies = 0;
        let mut ctl = [0; 1024];
        {
            let mut c =
                Channel::<8, 8>::new(&mut t.target.space, P + 1, 120, 1, &mut replies, 1, 9)
                    .unwrap();
            assert_eq!(c.bind_import(&mut lease), Err(DENIED));
            assert_eq!(c.take(r, 1, 0, &mut ctl), Err(DENIED));
        }
        let id;
        {
            let mut c =
                Channel::<8, 8>::new(&mut t.target.space, P, 120, 1, &mut replies, 1, 9).unwrap();
            c.bind_import(&mut lease).unwrap();
            let mut sq = [0u8; 128];
            sq[..8].copy_from_slice(&h.to_le_bytes());
            sq[8] = 1;
            sq[40] = 2;
            assert_eq!(c.submit(1, 0, 1, 3, |_| sq), Reply(0, 1, 1));
            c.take(r, 1, 3, &mut ctl).unwrap();
            let reply = u64::from_le_bytes(ctl[32..40].try_into().unwrap());
            assert_eq!(ctl[80], 2);
            id = s.revoke(P, permit).unwrap();
            assert_eq!(s.finish(P, id), Err(AGAIN));
            c.reply(r, reply, 0, 7, 0, None).unwrap();
            assert!(c.reply(r, reply, 0, 8, 0, None).is_err());
            assert_eq!(s.finish(P, id), Err(AGAIN));
            c.ack(1, 1).unwrap();
            assert_eq!(c.submit(1, 1, 1, 4, |_| sq).0, DENIED);
        }
        {
            let mut c =
                Channel::<8, 8>::new(&mut t.target.space, P, 120, 2, &mut replies, 1, 9).unwrap();
            assert_eq!(c.bind_import(&mut lease), Err(DENIED));
        }
        assert_eq!(t.admit(&mut s, t.identity(), h, 4).err(), Some(STALE));
        t.complete(&mut s, &lease).unwrap();
        s.finish(P, id).unwrap();
        t.withdraw(&mut s, P, h).unwrap();
    }
    #[test]
    fn authority_tag_branch_and_quota() {
        let (mut s, mut t) = setup();
        assert_eq!(t.import(&mut s, P + 1, issue(), 1, 0), Err(DENIED));
        assert_eq!(
            t.import(&mut s, P, q(0x404, 4, [2, SEND, 0, 0]), 1, 0),
            Err(DENIED)
        );
        for source in [1, 6] {
            assert!(
                t.import(&mut s, P, q(0x404, 1, [source, SEND, 0, 0]), 1, 0)
                    .is_err()
            )
        }
        assert_eq!(t.import(&mut s, P, issue(), 1, 1), Err(STALE));
        let (h, branch) = t
            .import(&mut s, P, q(0x404, 1, [2, SEND, 7, 0]), 1, 10)
            .unwrap();
        let v = s.lookup(h).unwrap();
        assert_eq!(
            (v.ty, v.oid, v.rights, v.branch),
            (4, t.identity(), Q | REV, branch)
        );
        assert_eq!(s.derive(h, Q, 0), Err(DENIED));
        assert_eq!(s.admit(h, SEND), Err(DENIED));
        assert_eq!(t.import(&mut s, P, issue(), 1, 0), Err(NO_RESOURCE));
        for args in [
            [2, SEND, 7, 0],
            [3, SEND, 7, h],
            [2, SEND, 8, h],
            [2, SEND | GIVE, 7, h],
            [2, SEND, 0, h],
        ] {
            assert_eq!(t.give(&mut s, P, q(0x403, 1, args), 1), Err(DENIED));
        }
        let args = [2, SEND, 7, h];
        assert_eq!(t.give(&mut s, P, q(0x403, 5, args), 1), Err(DENIED));
        let (mut other, _) = setup();
        assert_eq!(t.give(&mut other, P, q(0x403, 1, args), 1), Err(DENIED));
        let (dst, _) = t.give(&mut s, P, q(0x403, 1, args), 1).unwrap();
        let send = t.admit(&mut s, t.identity(), dst, 9).unwrap();
        assert_eq!((send.view().tag, send.view().rights), (7, SEND));
        assert_eq!(t.admit(&mut s, t.identity(), dst, 10).err(), Some(STALE));
        assert_eq!(t.give(&mut s, P, q(0x403, 1, args), 8), Err(STALE));
        assert_eq!(t.give(&mut s, P, q(0x403, 1, args), 10), Err(STALE));
        t.complete(&mut s, &send).unwrap();
        t.withdraw(&mut s, P, dst).unwrap();
        s.close(h).unwrap();
        assert_ne!(t.import(&mut s, P, issue(), 10, 0).unwrap().0, h);
    }
    #[test]
    fn failure_is_atomic_and_has_no_stale_alias() {
        let (mut s, mut t) = setup();
        let (permit, _) = t.import(&mut s, P, issue(), 1, 0).unwrap();
        for _ in 0..32 {
            // This candidate is unrelated to the grant. The certified
            // source must remain deliverable after failed attempts.
            assert_eq!(
                t.give(&mut s, P, q(0x403, 1, [3, SEND, 0, permit]), 1),
                Err(DENIED)
            );
        }
        let mut handles = [0; 8];
        for h in &mut handles {
            *h = t.give(&mut s, P, give(permit), 1).unwrap().0;
        }
        assert_eq!(t.give(&mut s, P, give(permit), 1), Err(NO_RESOURCE));
        let target = t.identity();
        for h in handles {
            t.withdraw(&mut s, P, h).unwrap();
        }
        let (new, _) = t.give(&mut s, P, give(permit), 1).unwrap();
        assert!(!handles.contains(&new));
        for h in handles {
            assert_eq!(t.admit(&mut s, target, h, 1).err(), Some(STALE));
        }
        let mut other = Domain::new(2).unwrap();
        let lease = t.admit(&mut s, target, new, 1).unwrap();
        assert_eq!(other.complete(&mut s, &lease), Err(DENIED));
        t.complete(&mut s, &lease).unwrap();
    }
    #[test]
    fn either_revocation_drains_one_admitted_send() {
        for side in 0..3 {
            let (mut s, mut t) = setup();
            let (h, _) = t.import(&mut s, P, issue(), 0, 0).unwrap();
            let child = s.derive(2, SEND | GIVE | REV, 0).unwrap();
            let (dst, _) = t
                .give(&mut s, P, q(0x403, 1, [child, SEND, 0, h]), 1)
                .unwrap();
            let target = t.identity();
            assert_eq!(t.admit(&mut s, target + 1, dst, 2).err(), Some(DENIED));
            let lease = t.admit(&mut s, target, dst, 2).unwrap();
            let id = s.revoke(P, [h, 2, child][side]).unwrap();
            assert_eq!(t.admit(&mut s, target, dst, 2).err(), Some(REVOKED));
            assert_eq!(s.finish(P, id), Err(AGAIN));
            t.withdraw(&mut s, P, dst).unwrap();
            assert_eq!(s.finish(P, id), Err(AGAIN));
            t.complete(&mut s, &lease).unwrap();
            assert_eq!(t.complete(&mut s, &lease), Err(STALE));
            s.finish(P, id).unwrap();
            assert_eq!(t.admit(&mut s, target, dst, 2).err(), Some(STALE));
        }
    }
    #[test]
    fn closing_does_not_revoke_or_retarget_old_grants() {
        let (mut s, mut t) = setup();
        let (h, _) = t.import(&mut s, P, issue(), 0, 0).unwrap();
        let (dst, _) = t.give(&mut s, P, give(h), 1).unwrap();
        s.close(h).unwrap();
        assert!(t.give(&mut s, P, give(h), 2).is_err());
        let (fresh, _) = t.import(&mut s, P, issue(), 2, 0).unwrap();
        let id = s.revoke(P, fresh).unwrap();
        s.finish(P, id).unwrap();
        let lease = t.admit(&mut s, t.identity(), dst, 2).unwrap();
        t.complete(&mut s, &lease).unwrap();
        t.withdraw(&mut s, P, dst).unwrap();
    }
}
