//! Boot-only synchronous routes for the signed Step chain. One authority per
//! endpoint, no queue or native entry, no reuse even after failed provisioning.
//! The trusted adapter serializes registration, admission and withdrawal.
use super::*;
use crate::{
    cspace::{EndpointAccess, EndpointClient, EndpointLease},
    invoke::Reply,
    ipc::Channel,
};
use core::sync::atomic::{AtomicU8, Ordering};

const BASE: u64 = 0x4002_0000;
static ISSUED: AtomicU8 = AtomicU8::new(0);

pub const fn endpoint(role: usize) -> u64 {
    BASE + role as u64
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Session {
    pub protocol: u64,
    pub method: u64,
    pub binding: u64,
    pub instance: u64,
    pub service: u64,
}

pub struct Registration {
    pub role: usize,
    pub caller: u64,
    pub sender: EndpointClient,
    pub receiver: u64,
    pub thread: Instance,
    pub entry: u64,
}

pub struct Route {
    config: Registration,
    origin: u64,
    session: Session,
    receive: EndpointClient,
    active: Option<u64>,
    unknown: Option<u64>,
    last: u64,
    open: bool,
    enabled: bool,
}

/// Held by the protected synchronous frame. Cannot be cloned or fabricated.
#[must_use]
pub struct Permit {
    lease: EndpointLease,
    session: Session,
    serial: u64,
    origin: u64,
    caller: u64,
    thread: Instance,
    tag: u64,
}
impl Permit {
    pub fn matches(
        &self,
        thread: Instance,
        origin: u64,
        caller: u64,
        tag: u64,
        serial: u64,
    ) -> bool {
        self.thread == thread
            && self.origin == origin
            && self.caller == caller
            && self.tag == tag
            && self.serial == serial
    }
    pub fn endpoint(&self) -> u64 {
        self.lease.view().oid
    }
}

impl Route {
    pub fn bind(
        manager: &mut Space<256>,
        root: &mut Space<4>,
        principal: u64,
        target: &mut Space<4>,
        config: Registration,
    ) -> Result<Self> {
        let role = config.role;
        if !(1..=3).contains(&role)
            || config.entry == 0
            || config.caller == 0
            || config.receiver == 0
            || config.receiver == config.caller
            || root.partition() != 1
            || config.thread.cpu == u64::MAX
            || require(root, 1, 5, Q)?.oid != config.thread.oid
        {
            return Err(DENIED);
        }
        let oid = endpoint(role);
        let notify = require(root, 3, 7, Q | WAIT)?.oid;
        let receive = target.endpoint_client(config.receiver, 2)?;
        let lease =
            target.admit_endpoint(config.receiver, &receive, oid, EndpointAccess::Receive)?;
        target.complete_endpoint(&lease)?;
        if ISSUED.fetch_or(1 << role, Ordering::AcqRel) & (1 << role) != 0 {
            return Err(BUSY);
        }
        let service = BASE + 0x100 + role as u64;
        let space = manager.free_handle()?;
        manager.install(space, service, 4, BIND, false)?;
        let result = (|| {
            let admin = manager.free_handle()?;
            manager.install(admin, oid, 6, CTL | BIND, false)?;
            let bind = (|| {
                let mut ids = 0;
                let mut channel =
                    Channel::<8, 4>::new(root, principal, oid, 1, &mut ids, 1, notify)?;
                channel.bind_receiver(manager, admin, space, service, target)
            })();
            manager.close(admin)?;
            bind
        })();
        manager.close(space)?;
        let Reply(0, binding, 0) = result? else {
            return Err(DENIED);
        };
        Ok(Self {
            config,
            origin: principal,
            receive,
            session: Session {
                protocol: u64::from_le_bytes(*b"step-v01"),
                method: 1,
                binding,
                instance: target.identity(),
                service,
            },
            active: None,
            unknown: None,
            last: 0,
            open: true,
            enabled: true,
        })
    }
    pub fn session(&self) -> Session {
        self.session
    }
    pub fn evict(&mut self) {
        self.receive.evict();
    }

    /// Bound the single synchronous slot to zero or one. This does not
    /// withdraw an active frame or permit a withdrawn route to reopen.
    pub fn capacity(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Called only after the caller's own SEND, deadline, active chain,
    /// stack and frame capacity have been checked under the same ownership.
    pub fn enter(
        &mut self,
        target: &mut Space<4>,
        send: &EndpointLease,
        caller: u64,
        thread: Instance,
        session: Session,
        serial: u64,
    ) -> Result<(Permit, u64)> {
        if !send.originates_from(caller, &self.config.sender)
            || send.view().oid != endpoint(self.config.role)
            || send.view().rights & (1 << 10) == 0
            || !self.open
            || session != self.session
            || target.identity() != session.instance
            || thread != self.config.thread
            || caller != self.config.caller
            || serial <= self.last
            || target.partition() != 1
        {
            return Err(DENIED);
        }
        if !self.enabled || self.active.is_some() {
            return Err(BUSY);
        }
        let lease = target.admit_endpoint(
            self.config.receiver,
            &self.receive,
            endpoint(self.config.role),
            EndpointAccess::Receive,
        )?;
        self.active = Some(serial);
        self.last = serial;
        Ok((
            Permit {
                lease,
                session,
                serial,
                origin: self.origin,
                caller,
                thread,
                tag: send.view().tag,
            },
            self.config.entry,
        ))
    }
    pub fn retained(&self, target: &Space<4>, permit: &Permit) -> bool {
        self.open
            && self.active == Some(permit.serial)
            && permit.session == self.session
            && target.identity() == permit.session.instance
            && permit.endpoint() == endpoint(self.config.role)
    }
    pub fn finish(&mut self, target: &mut Space<4>, permit: Permit) -> Result<()> {
        if !self.retained(target, &permit) {
            return Err(STALE);
        }
        target.complete_endpoint(&permit.lease)?;
        self.active = None;
        Ok(())
    }
    /// The off-stack owner takes responsibility for an entered request
    /// whose effect cannot be reconstructed. Seal this single-use route
    /// before making the terminal result available to the drain worker.
    pub fn abandon(&mut self, target: &mut Space<4>, permit: Permit, old: Instance) -> Result<()> {
        let root = self.config.thread;
        if old.oid != root.oid
            || old.generation != root.generation
            || old.cpu != root.cpu
            || old.seq < root.seq
            || self.unknown.is_some()
        {
            return Err(STALE);
        }
        let serial = permit.serial;
        self.finish(target, permit)?;
        self.withdraw()?;
        self.unknown = Some(serial);
        Ok(())
    }
    /// No async reply token or target window survives the failed stack.
    pub fn take_unknown(&mut self, serial: u64) -> Result<Reply> {
        if self.unknown != Some(serial) {
            return Err(STALE);
        }
        self.unknown = None;
        Ok(Reply::error(-20))
    }

    pub fn withdraw(&mut self) -> Result<()> {
        if self.active.is_some() {
            return Err(BUSY);
        }
        if !self.open {
            return Err(STALE);
        }
        self.open = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_stack_terminal_is_exclusive_and_never_reopens() {
        let mut m = Space::new(1);
        let mut a = Space::new(1);
        let mut b = Space::new(1);
        let t = Instance {
            oid: 9,
            seq: 5,
            generation: 1,
            cpu: 0,
        };
        a.install(1, t.oid, 5, Q, true).unwrap();
        a.install(3, 10, 7, Q | WAIT, true).unwrap();
        a.install(4, endpoint(2), 6, 1 << 10, false).unwrap();
        b.install(2, endpoint(2), 6, 1 << 11, false).unwrap();
        let sender = a.endpoint_client(100, 4).unwrap();
        let mut route = Route::bind(
            &mut m,
            &mut a,
            100,
            &mut b,
            Registration {
                sender,
                role: 2,
                caller: 100,
                receiver: 101,
                thread: t,
                entry: 42,
            },
        )
        .unwrap();
        let s = route.session();
        let send = a
            .admit_endpoint(100, &sender, endpoint(2), EndpointAccess::Send)
            .unwrap();
        let (permit, _) = route.enter(&mut b, &send, 100, t, s, 9).unwrap();
        assert_eq!(route.take_unknown(9), Err(STALE));
        route
            .abandon(&mut b, permit, Instance { seq: 9, ..t })
            .unwrap();
        assert_eq!(route.take_unknown(8), Err(STALE));
        assert_eq!(route.take_unknown(9), Ok(Reply::error(-20)));
        assert_eq!(route.take_unknown(9), Err(STALE));
        assert_eq!(route.withdraw(), Err(STALE));
        assert_eq!(
            route.enter(&mut b, &send, 100, t, s, 10).err(),
            Some(DENIED)
        );
        a.complete_endpoint(&send).unwrap();
    }

    #[test]
    fn binding_is_exclusive_and_rejects_stale_or_foreign_frames() {
        let mut m = Space::new(1);
        let mut a = Space::new(1);
        let mut b = Space::new(1);
        let mut replacement = Space::new(1);
        let t = Instance {
            oid: 9,
            seq: 5,
            generation: 1,
            cpu: 0,
        };
        a.install(1, t.oid, 5, Q, true).unwrap();
        a.install(3, 10, 7, Q | WAIT, true).unwrap();
        a.install(4, endpoint(1), 6, 1 << 10, false).unwrap();
        for s in [&mut b, &mut replacement] {
            s.install(2, endpoint(1), 6, 1 << 11, false).unwrap();
            s.ensure_instance().unwrap();
        }
        let sender = a.endpoint_client(100, 4).unwrap();
        let config = || Registration {
            sender,
            role: 1,
            caller: 100,
            receiver: 101,
            thread: t,
            entry: 42,
        };
        let mut r = Route::bind(&mut m, &mut a, 100, &mut b, config()).unwrap();
        assert_eq!(
            Route::bind(&mut m, &mut a, 100, &mut replacement, config()).err(),
            Some(BUSY)
        );
        let send = a
            .admit_endpoint(100, &sender, endpoint(1), EndpointAccess::Send)
            .unwrap();
        let s = r.session();
        let mut foreign = Space::<4>::new(1);
        foreign.install(4, endpoint(1), 6, 1 << 10, false).unwrap();
        let wrong = foreign.endpoint_client(100, 4).unwrap();
        let lease = foreign
            .admit_endpoint(100, &wrong, endpoint(1), EndpointAccess::Send)
            .unwrap();
        assert_eq!(r.enter(&mut b, &lease, 100, t, s, 1).err(), Some(DENIED));
        foreign.complete_endpoint(&lease).unwrap();
        for bad in [
            Session { binding: 0, ..s },
            Session { protocol: 0, ..s },
            Session { method: 2, ..s },
            Session { service: 0, ..s },
            Session { instance: 0, ..s },
        ] {
            assert_eq!(r.enter(&mut b, &send, 100, t, bad, 1).err(), Some(DENIED));
        }
        for wrong in [
            Instance { cpu: 1, ..t },
            Instance { seq: 6, ..t },
            Instance { generation: 2, ..t },
        ] {
            assert_eq!(r.enter(&mut b, &send, 100, wrong, s, 1).err(), Some(DENIED));
        }
        assert_eq!(
            r.enter(&mut replacement, &send, 100, t, s, 1).err(),
            Some(DENIED)
        );
        assert_eq!(r.enter(&mut b, &send, 101, t, s, 1).err(), Some(DENIED));
        let (p, entry) = r.enter(&mut b, &send, 100, t, s, 1).unwrap();
        assert_eq!(entry, 42);
        assert_eq!(r.enter(&mut b, &send, 100, t, s, 2).err(), Some(BUSY));
        assert_eq!(r.withdraw(), Err(BUSY));
        r.finish(&mut b, p).unwrap();
        assert_eq!(r.enter(&mut b, &send, 100, t, s, 1).err(), Some(DENIED));
        r.withdraw().unwrap();
        assert_eq!(r.enter(&mut b, &send, 100, t, s, 2).err(), Some(DENIED));
        assert_eq!(r.withdraw(), Err(STALE));
        a.complete_endpoint(&send).unwrap();
        b.close(2).unwrap();
        a.close(4).unwrap();
    }
}
