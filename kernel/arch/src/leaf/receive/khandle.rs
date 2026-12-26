//! Boot-private authority for one signed Receive continuation. The channel
//! still settles on M1. No CSpace pointer or lease enters a Go frame.
use super::*;
use glenda_core::{
    cspace::{AGAIN, EndpointAccess, EndpointClient, EndpointLease, STALE, Space},
    invoke::{BAD_HANDLE, DENIED},
};
use glenda_go_runtime::heap::Color;

const ENDPOINT: u16 = 6;
const OID: u64 = 7;
const SEND: u64 = 1 << 10;
const RECV: u64 = 1 << 11;
const OWNER: u64 = 1;
const INDEPENDENT: u64 = 2;
const PEER: u64 = 3;
const REUSED: u64 = OWNER + 4;

pub(super) struct Handles {
    space: Space<4>,
    owner: Option<Owner>,
}

struct Owner {
    task: Task,
    clients: [EndpointClient; 2],
    independent: EndpointClient,
    lease: EndpointLease,
    ticket: u64,
}

impl Handles {
    pub(super) fn new() -> Self {
        Self {
            space: Space::new(1),
            owner: None,
        }
    }

    // Compare both the cached client and its evicted copy to a direct H
    // admission, including the branch identity on every successful lookup.
    fn compare(
        &mut self,
        principal: u64,
        clients: &[EndpointClient; 2],
        access: EndpointAccess,
        expected: Result<(), i64>,
    ) {
        let rights = match access {
            EndpointAccess::Send => SEND,
            EndpointAccess::Receive => RECV,
        };
        let s = &mut self.space;
        require(s.admit(OWNER, rights).and_then(|id| s.complete(id)) == expected);
        for client in clients {
            let result = s
                .admit_endpoint(principal, client, OID, access)
                .and_then(|lease| {
                    require(s.lookup(OWNER) == Ok(lease.view()));
                    s.complete_endpoint(&lease)
                });
            require(result == expected);
        }
    }

    pub(super) fn park(
        &mut self,
        principal: u64,
        task: Task,
        e: &Executor<'_, 2>,
        c: &mut Carrier<'_, '_>,
    ) {
        require(self.owner.is_none() && e.phase(task) == Ok(Phase::Suspended));
        let s = &mut self.space;
        s.install(OWNER, OID, ENDPOINT, SEND | RECV, false).unwrap();
        s.install(INDEPENDENT, OID, ENDPOINT, SEND, false).unwrap();
        s.install(PEER, OID, ENDPOINT, RECV, false).unwrap();
        let client = s.endpoint_client(principal, OWNER).unwrap();
        let independent = s.endpoint_client(principal, INDEPENDENT).unwrap();
        let mut clients = [client; 2];
        let lease = s
            .admit_endpoint(principal, &client, OID, EndpointAccess::Send)
            .unwrap();

        let mut storage = [0];
        let roots = e.roots(&mut storage).unwrap();
        require(roots == [c.parameter]);
        let mut cycle = c.heap.begin_mark(roots).unwrap();
        require(cycle.color(c.live_child) == Ok(Color::White));
        clients[1].evict();
        self.compare(principal, &clients, EndpointAccess::Send, Ok(()));
        require(cycle.step(1) == Ok(1) && cycle.color(c.live_child) == Ok(Color::Gray));
        let ticket = self.space.restrict(principal, OWNER, RECV).unwrap();
        self.compare(principal, &clients, EndpointAccess::Send, Err(DENIED));
        self.compare(principal, &clients, EndpointAccess::Receive, Ok(()));
        require(self.space.finish(principal, ticket) == Err(AGAIN));
        // The unrooted allocation made in gate(5) must still be collected.
        require(cycle.finish(e.roots(&mut storage).unwrap()) == Ok(1));
        require(c.heap.live_count() == 2 && c.heap.read(c.live_child).is_ok());
        self.owner = Some(Owner {
            task,
            clients,
            independent,
            lease,
            ticket,
        });
    }

    pub(super) fn peer(
        &mut self,
        principal: u64,
        task: Task,
        e: &Executor<'_, 2>,
        c: &mut Carrier<'_, '_>,
    ) -> EndpointLease {
        let owner = self.owner.as_ref().unwrap();
        require(owner.task == task && e.phase(task) == Ok(Phase::Suspended));
        let s = &mut self.space;
        require(s.lookup(OWNER).unwrap().rights == RECV);
        for client in &owner.clients {
            require(
                s.admit_endpoint(principal, client, OID, EndpointAccess::Receive)
                    .err()
                    == Some(DENIED),
            );
            require(s.close_endpoint(principal, client) == Err(DENIED));
        }
        let mut storage = [0];
        let roots = e.roots(&mut storage).unwrap();
        require(roots == [c.parameter]);
        let mut cycle = c.heap.begin_mark(roots).unwrap();
        require(cycle.step(1) == Ok(1) && cycle.color(c.live_child) == Ok(Color::Gray));
        // Close the peer grant to new uses. Its one admitted delivery must
        // remain live until the LLGo continuation actually returns.
        let local = s.endpoint_client(principal, PEER).unwrap();
        let lease = s
            .admit_endpoint(principal, &local, OID, EndpointAccess::Receive)
            .unwrap();
        s.close_endpoint(principal, &local).unwrap();
        require(
            s.admit(PEER, RECV) == Err(BAD_HANDLE)
                && s.admit_endpoint(principal, &local, OID, EndpointAccess::Receive)
                    .err()
                    == Some(BAD_HANDLE),
        );
        require(cycle.finish(e.roots(&mut storage).unwrap()) == Ok(0));
        lease
    }

    pub(super) fn delivered(&mut self, task: Task, lease: EndpointLease) {
        require(self.owner.as_ref().unwrap().task == task);
        self.space.complete_endpoint(&lease).unwrap();
        require(self.space.complete_endpoint(&lease) == Err(STALE));
    }

    pub(super) fn release(&mut self, principal: u64) {
        let owner = self.owner.take().unwrap();
        let clients = owner.clients;
        self.compare(principal, &clients, EndpointAccess::Receive, Ok(()));
        let s = &mut self.space;
        require(s.finish(principal, owner.ticket) == Err(AGAIN));
        s.complete_endpoint(&owner.lease).unwrap();
        s.finish(principal, owner.ticket).unwrap();
        let old = s.lookup(OWNER).unwrap();
        s.close_endpoint(principal, &clients[1]).unwrap();
        s.install(REUSED, OID, ENDPOINT, RECV, false).unwrap();
        require(s.lookup(REUSED).unwrap().branch != old.branch);
        self.compare(
            principal,
            &clients,
            EndpointAccess::Receive,
            Err(BAD_HANDLE),
        );
        let s = &mut self.space;
        for client in clients {
            require(s.close_endpoint(principal, &client) == Err(BAD_HANDLE));
        }
        let fresh = s.endpoint_client(principal, REUSED).unwrap();
        for (client, access) in [
            (fresh, EndpointAccess::Receive),
            (owner.independent, EndpointAccess::Send),
        ] {
            let lease = s.admit_endpoint(principal, &client, OID, access).unwrap();
            s.complete_endpoint(&lease).unwrap();
            s.close_endpoint(principal, &client).unwrap();
        }
        require(
            [OWNER, PEER, REUSED, INDEPENDENT]
                .iter()
                .all(|&h| s.lookup(h) == Err(BAD_HANDLE)),
        );
    }

    pub(super) fn drained(&self) -> bool {
        self.owner.is_none()
    }
}
