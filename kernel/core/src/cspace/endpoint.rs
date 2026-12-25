//! Endpoint-only kernel references for the directly indexed CSpace.
//! The trusted caller obtains the effective principal and Space from the
//! current protected execution record, never from wire data or a Go argument.
//! This checks authority only. Endpoint order, binding, session and method
//! checks remain necessary under the same exclusive ownership before commit.
use super::{ENDPOINT, EXHAUSTED, RECV, STALE, Space, View};
use crate::invoke::{DENIED, INVALID, WRONG_TYPE};
use core::sync::atomic::{AtomicU64, Ordering};

const SEND: u64 = 1 << 10;
// Allocated once per participating Space, never on the fast path. Unlike
// partition, address, and H, this identity cannot be shared or recycled.
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
struct KHandle {
    node: usize,
    branch: u64,
}

/// Protected Rust-side association. Copying creates no grant or extra slot.
/// No pointer into the Space survives a critical section.
#[derive(Clone, Copy)]
pub struct EndpointClient {
    instance: u64,
    principal: u64,
    h: u64,
    cache: Option<KHandle>,
}

impl EndpointClient {
    /// Revert to full H lookup. This cannot switch space or principal.
    pub fn evict(&mut self) {
        self.cache = None;
    }
}

#[derive(Clone, Copy)]
pub enum EndpointAccess {
    Send,
    Receive,
}

/// An admitted use outlives aliases and can only be retired in its own space.
#[must_use]
pub struct EndpointLease {
    instance: u64,
    id: u64,
    view: View,
}

impl EndpointLease {
    /// Supplementary origin check on an already admitted use. Grants no
    /// access and cannot replace admit_endpoint on the current caller.
    pub(crate) fn originates_from(&self, principal: u64, client: &EndpointClient) -> bool {
        self.instance == client.instance && principal == client.principal
    }

    pub fn view(&self) -> View {
        self.view
    }
}

impl<const N: usize> Space<N> {
    /// Protected identity shared by bindings and cached endpoint clients.
    /// Allocating it is a cold operation and moves no handles.
    pub(crate) fn ensure_instance(&mut self) -> Result<u64, i64> {
        if self.instance == 0 {
            self.instance = NEXT_INSTANCE
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
                .map_err(|_| EXHAUSTED)?;
        }
        Ok(self.instance)
    }

    pub(crate) fn identity(&self) -> u64 {
        self.instance
    }

    pub fn endpoint_client(&mut self, principal: u64, h: u64) -> Result<EndpointClient, i64> {
        if principal == 0 {
            return Err(INVALID);
        }
        let node = self.resolve(h)?;
        let view = self.node(node).view;
        if view.ty != ENDPOINT {
            return Err(WRONG_TYPE);
        }
        self.ensure_instance()?;
        Ok(EndpointClient {
            instance: self.instance,
            principal,
            h,
            cache: Some(KHandle {
                node,
                branch: view.branch,
            }),
        })
    }

    fn endpoint_node(&self, principal: u64, client: &EndpointClient) -> Result<usize, i64> {
        if self.instance != client.instance || principal != client.principal {
            return Err(DENIED);
        }
        if let Some(key) = client.cache {
            // A weak index pins no storage. Validate the full identity before
            // using the node, then walk every source exactly as resolve does.
            if self.nodes[key.node]
                .is_some_and(|node| node.handle == Some(client.h) && node.view.branch == key.branch)
            {
                return self.check_sources(key.node);
            }
        }
        // Slot.last is strictly monotonic. The original full H is never
        // valid after detach, even when another node has reused its slot.
        self.resolve(client.h)
    }

    pub fn admit_endpoint(
        &mut self,
        principal: u64,
        client: &EndpointClient,
        oid: u64,
        access: EndpointAccess,
    ) -> Result<EndpointLease, i64> {
        let node = self.endpoint_node(principal, client)?;
        let view = self.node(node).view;
        if view.ty != ENDPOINT {
            return Err(WRONG_TYPE);
        }
        if view.oid != oid {
            return Err(DENIED);
        }
        let rights = match access {
            EndpointAccess::Send => SEND,
            EndpointAccess::Receive => RECV,
        };
        let id = self.admit_node(node, rights)?;
        Ok(EndpointLease {
            instance: self.instance,
            id,
            view,
        })
    }

    pub fn complete_endpoint(&mut self, lease: &EndpointLease) -> Result<(), i64> {
        if self.instance != lease.instance {
            return Err(STALE);
        }
        self.complete(lease.id)
    }

    pub fn close_endpoint(&mut self, principal: u64, client: &EndpointClient) -> Result<(), i64> {
        self.endpoint_node(principal, client)?;
        self.close(client.h)
    }
}

#[cfg(test)]
mod tests {
    use super::EndpointAccess::{Receive, Send};
    use super::*;
    use crate::cspace::{AGAIN, BUSY, CTL, DUP, NO_RESOURCE, REV, REVOKED};
    use crate::invoke::BAD_HANDLE;

    fn space() -> Space<8> {
        let mut s = Space::new(42);
        s.install(1, 77, ENDPOINT, SEND | RECV | DUP | REV | CTL, false)
            .unwrap();
        s
    }

    fn exercise_both(s: &mut Space<8>, client: EndpointClient, expected: Result<(), i64>) {
        let mut uncached = client;
        uncached.evict();
        for c in [client, uncached] {
            let result = s.admit_endpoint(8, &c, 77, Send).and_then(|lease| {
                assert_eq!(lease.view(), s.lookup(c.h).unwrap());
                s.complete_endpoint(&lease)
            });
            assert_eq!(result, expected);
        }
        assert_eq!(
            s.admit(client.h, SEND).and_then(|id| s.complete(id)),
            expected
        );
    }

    #[test]
    fn shrink_close_and_recycle_match_h() {
        let mut s = space();
        let a = s.endpoint_client(8, 1).unwrap();
        let alias = a;
        let h = s.derive(1, SEND, 9).unwrap();
        let child = s.endpoint_client(8, h).unwrap();
        let use_a = s.admit_endpoint(8, &a, 77, Send).unwrap();
        let ticket = s.restrict(8, 1, RECV).unwrap();
        exercise_both(&mut s, alias, Err(DENIED));
        assert_eq!(s.finish(8, ticket), Err(AGAIN));
        s.complete_endpoint(&use_a).unwrap();
        assert_eq!(s.complete_endpoint(&use_a), Err(STALE));
        s.finish(8, ticket).unwrap();
        let recv = s.admit_endpoint(8, &alias, 77, Receive).unwrap();
        s.close_endpoint(8, &a).unwrap();
        assert_eq!(
            s.admit_endpoint(8, &alias, 77, Receive).err(),
            Some(BAD_HANDLE)
        );
        s.complete_endpoint(&recv).unwrap();
        s.install(9, 77, ENDPOINT, SEND, false).unwrap();
        exercise_both(&mut s, alias, Err(BAD_HANDLE));
        exercise_both(&mut s, child, Ok(()));
        let tagged = s.admit_endpoint(8, &child, 77, Send).unwrap();
        assert_eq!(tagged.view().tag, 9);
        s.complete_endpoint(&tagged).unwrap();
        s.close_endpoint(8, &child).unwrap();
        let fresh = s.endpoint_client(8, 9).unwrap();
        exercise_both(&mut s, fresh, Ok(()));
    }

    #[test]
    fn source_revocation_drains_inflight() {
        let mut s = space();
        let child = s.derive(1, SEND | DUP, 0).unwrap();
        let h = s.derive(child, SEND, 0).unwrap();
        s.close(child).unwrap();
        let c = s.endpoint_client(8, h).unwrap();
        let lease = s.admit_endpoint(8, &c, 77, Send).unwrap();
        let ticket = s.revoke(8, 1).unwrap();
        exercise_both(&mut s, c, Err(REVOKED));
        assert_eq!(s.finish(8, ticket), Err(AGAIN));
        s.complete_endpoint(&lease).unwrap();
        s.finish(8, ticket).unwrap();
        exercise_both(&mut s, c, Err(BAD_HANDLE));
        assert!(!s.retained(77));
    }

    #[test]
    fn same_h_and_same_partition_do_not_confer_authority() {
        let mut a = space();
        let mut b = space();
        let mut client = a.endpoint_client(8, 1).unwrap();
        let local = b.endpoint_client(8, 1).unwrap();
        let x = a.admit_endpoint(8, &client, 77, Send).unwrap();
        let y = b.admit_endpoint(8, &local, 77, Send).unwrap();
        assert_eq!(b.complete_endpoint(&x), Err(STALE));
        for _ in 0..2 {
            assert_eq!(b.admit_endpoint(8, &client, 77, Send).err(), Some(DENIED));
            assert_eq!(b.close_endpoint(8, &client), Err(DENIED));
            assert_eq!(a.admit_endpoint(9, &client, 77, Send).err(), Some(DENIED));
            assert_eq!(a.close_endpoint(9, &client), Err(DENIED));
            assert_eq!(a.admit_endpoint(8, &client, 78, Send).err(), Some(DENIED));
            client.evict();
        }
        a.complete_endpoint(&x).unwrap();
        b.complete_endpoint(&y).unwrap();
        a = space();
        let fresh = a.endpoint_client(8, 1).unwrap();
        assert_eq!(a.admit_endpoint(8, &client, 77, Send).err(), Some(DENIED));
        exercise_both(&mut a, fresh, Ok(()));
    }

    #[test]
    fn failed_close_capacity_and_wrong_kind() {
        let mut s = Space::<2>::new(1);
        s.install(1, 77, ENDPOINT, SEND, true).unwrap();
        s.install(2, 78, 1, SEND, false).unwrap();
        assert_eq!(s.endpoint_client(8, 2).err(), Some(WRONG_TYPE));
        assert_eq!(s.endpoint_client(0, 1).err(), Some(INVALID));
        let a = s.endpoint_client(8, 1).unwrap();
        let alias = a;
        assert_eq!(s.close_endpoint(8, &a), Err(BUSY));
        let x = s.admit_endpoint(8, &alias, 77, Send).unwrap();
        let y = s.admit(1, SEND).unwrap();
        assert_eq!(s.admit_endpoint(8, &a, 77, Send).err(), Some(NO_RESOURCE));
        s.complete(y).unwrap();
        s.complete_endpoint(&x).unwrap();
    }
}
