//! 0403 for managed same-partition SEND clients. Keep the destination
//! opaque. A destination handle can never be used without validating the
//! retained source child. Delivery, admission and revocation are serialized
//! by the joint management owner; neither space can escape a transaction.
use super::*;
use crate::invoke::{INVOKE, Request, WRONG_TYPE};

pub mod import;
const CREATE: u64 = 512;
const GIVE: u64 = 4;
const SEND: u64 = 1024;
pub(crate) struct Target<const N: usize> {
    space: Space<N>,
}
#[derive(Clone, Copy)]
pub(crate) struct Installed {
    owner: u64,
    target: u64,
    source: u64,
    handle: u64,
    view: View,
    branch: u64,
}
impl Installed {
    pub(crate) fn result(self) -> (u64, u64) {
        (self.handle, self.view.branch)
    }
}
/// Only an admitted local 0403 send can pin a proxy's sender space.
/// The hold cannot be cloned and survives source revocation for drain.
#[must_use]
pub(crate) struct Held {
    owner: u64,
    target: u64,
    lease: u64,
}
impl Held {
    pub(crate) fn finish<const M: usize>(self, issuer: &mut Space<M>) -> Result<(), i64> {
        if issuer.identity() != self.owner {
            return Err(STALE);
        }
        issuer.complete(self.lease)
    }
}
impl<const N: usize> Target<N> {
    pub(crate) fn create(partition: u64) -> Result<Self, i64> {
        let mut space = Space::new(partition);
        space.ensure_instance()?;
        Ok(Self { space })
    }
    pub(crate) fn id(&self) -> u64 {
        self.space.identity()
    }
    pub(crate) fn give<const M: usize>(
        &mut self,
        issuer: &mut Space<M>,
        request: Request,
    ) -> Result<Installed, i64> {
        if issuer.partition() != self.space.partition() || request.args[3] != 0 {
            return Err(DENIED);
        }
        self.install(issuer, request)
    }
    // Only after the caller checks same-partition or both import chains.
    fn install<const M: usize>(
        &mut self,
        issuer: &mut Space<M>,
        request: Request,
    ) -> Result<Installed, i64> {
        if request.number != INVOKE || request.method != 0x403 {
            return Err(INVALID);
        }
        let dest = issuer.lookup(request.handle)?;
        if dest.ty != 4 {
            return Err(WRONG_TYPE);
        }
        if dest.rights & CREATE == 0 || dest.oid != self.id() {
            return Err(DENIED);
        }
        let [h, rights, tag, _] = request.args;
        let n = issuer.resolve(h)?;
        let node = issuer.node(n);
        let view = node.view;
        if view.ty != ENDPOINT {
            return Err(WRONG_TYPE);
        }
        if rights != SEND
            || view.rights & (SEND | GIVE) != SEND | GIVE
            || (view.tag != 0 && tag != view.tag)
            || (tag != 0 && view.tag == 0 && (view.rights & CTL == 0 || node.parent.is_some()))
        {
            return Err(DENIED);
        }
        let owner = issuer.ensure_instance()?;
        let source = issuer.free_handle()?;
        let handle = self.space.free_handle()?;
        // Charge provenance to the issuing space. Closing the original
        // handle must not discard this node's ancestor, even on slot reuse.
        let child = Node {
            view: View {
                rights,
                tag,
                ..view
            },
            parent: Some(n),
            permanent: false,
            closed: false,
            handle: Some(source),
        };
        issuer.insert(source, child)?;
        if let Err(e) = self.space.insert(
            handle,
            Node {
                parent: None,
                handle: Some(handle),
                ..child
            },
        ) {
            issuer.close(source)?;
            return Err(e);
        }
        Ok(Installed {
            owner,
            target: self.id(),
            source,
            handle,
            view: self.space.lookup(handle)?,
            branch: issuer.lookup(source)?.branch,
        })
    }
    pub(crate) fn validate<const M: usize>(
        &self,
        issuer: &Space<M>,
        grant: Installed,
    ) -> Result<(), i64> {
        if grant.owner != issuer.identity()
            || grant.target != self.id()
            || self.space.lookup(grant.handle)? != grant.view
        {
            return Err(STALE);
        }
        let source = issuer.lookup(grant.source)?;
        if source
            != (View {
                branch: grant.branch,
                ..grant.view
            })
        {
            return Err(REVOKED);
        }
        Ok(())
    }
    pub(crate) fn local_sender(&mut self, held: &Held) -> Result<&mut Space<N>, i64> {
        if held.target != self.id() {
            return Err(STALE);
        }
        Ok(&mut self.space)
    }
    pub(crate) fn hold<const M: usize>(
        &self,
        issuer: &mut Space<M>,
        g: Installed,
    ) -> Result<Held, i64> {
        self.validate(issuer, g)?;
        Ok(Held {
            owner: issuer.identity(),
            target: self.id(),
            lease: issuer.admit(g.source, SEND)?,
        })
    }
    pub(crate) fn send<const M: usize, R>(
        &mut self,
        issuer: &mut Space<M>,
        grant: Installed,
        publish: impl FnOnce(&mut Space<N>, u64) -> Result<R, i64>,
    ) -> Result<R, i64> {
        self.validate(issuer, grant)?;
        let lease = issuer.admit(grant.source, SEND)?;
        let result = publish(&mut self.space, grant.handle);
        issuer.complete(lease)?;
        result
    }
    pub(crate) fn withdraw<const M: usize>(
        &mut self,
        issuer: &mut Space<M>,
        grant: Installed,
    ) -> Result<(), i64> {
        if grant.owner != issuer.identity()
            || grant.target != self.id()
            || self.space.lookup(grant.handle)? != grant.view
        {
            return Err(STALE);
        }
        self.space.close(grant.handle)?;
        if issuer
            .lookup(grant.source)
            .is_ok_and(|v| v.branch == grant.branch)
        {
            issuer.close(grant.source)?
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_import_or_handle_shortcuts() {
        let mut t = Target::<8>::create(1).unwrap();
        let mut s = Space::<16>::new(1);
        let mut other = Target::<8>::create(1).unwrap();
        let mut foreign = Target::<8>::create(2).unwrap();
        s.install(1, t.id(), 4, CREATE, false).unwrap();
        s.install(2, 41, 6, SEND | GIVE | CTL | REV, false).unwrap();
        s.install(3, t.id(), 4, 1, false).unwrap();
        s.install(4, foreign.id(), 4, CREATE, false).unwrap();
        s.install(5, 41, 6, SEND | DUP, false).unwrap();
        let request = |handle, args| Request {
            number: INVOKE,
            method: 0x403,
            handle,
            args,
        };
        for (h, args) in [
            (1, [2, SEND | GIVE, 0, 0]),
            (1, [2, SEND, 0, 5]),
            (1, [5, SEND, 0, 0]),
            (3, [2, SEND, 0, 0]),
        ] {
            assert_eq!(t.give(&mut s, request(h, args)).err(), Some(DENIED));
        }
        assert_eq!(
            other.give(&mut s, request(1, [2, SEND, 0, 0])).err(),
            Some(DENIED)
        );
        assert_eq!(
            foreign.give(&mut s, request(4, [2, SEND, 0, 0])).err(),
            Some(DENIED)
        );
        let client = t.give(&mut s, request(1, [2, SEND, 11, 0])).unwrap();
        assert_eq!(
            t.send(&mut s, client, |space, h| {
                let v = space.lookup(h)?;
                Ok((v.oid, v.tag, v.rights))
            }),
            Ok((41, 11, SEND))
        );
        let id = s.revoke(1, 2).unwrap();
        assert_eq!(t.validate(&s, client), Err(REVOKED));
        s.progress(1, id).unwrap();
        s.finish(1, id).unwrap();
        t.withdraw(&mut s, client).unwrap();
        assert!(t.withdraw(&mut s, client).is_err());
    }
}
