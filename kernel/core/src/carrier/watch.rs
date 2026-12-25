//! One protected Watch record attached to a private notification.
//! The owning scheduler serializes the ticket, notification and Space.
//! The grant is installed before activation, not selected by a wire OID.
use super::*;
use crate::{
    cspace::NO_RESOURCE,
    invoke::{INVOKE, Reply, Request, UNSUPPORTED},
    ipc::{Notification, Wait},
};

struct Binding {
    ticket: u64,
    mask: u64,
    pin: u64,
}

pub struct Watch {
    owner: u64,
    instance: u64,
    handle: u64,
    grant: View,
    allowed: u64,
    event: Notification<1>,
    active: Option<Binding>,
}

impl Watch {
    /// Commit an independent, pre-reserved root, not a copy of the
    /// Q|WAIT completion handle. No wire method can create an object.
    pub fn create<const N: usize>(
        s: &mut Space<N>,
        owner: u64,
        handle: u64,
        oid: u64,
    ) -> Result<Self> {
        if owner == 0 {
            return Err(INVALID);
        }
        s.ensure_instance()?;
        s.install(handle, oid, 7, WAIT | SIGNAL, false)?;
        Self::new(s, owner, handle, u64::MAX)
    }

    fn new<const N: usize>(
        s: &mut Space<N>,
        owner: u64,
        handle: u64,
        allowed: u64,
    ) -> Result<Self> {
        if owner == 0 || allowed == 0 {
            return Err(INVALID);
        }
        let grant = require(s, handle, 7, WAIT | SIGNAL)?;
        Ok(Self {
            owner,
            instance: s.ensure_instance()?,
            handle,
            grant,
            allowed,
            event: Notification::new(grant.oid),
            active: None,
        })
    }

    fn check<const N: usize>(&self, s: &Space<N>) -> Result<()> {
        if self.instance != s.identity() {
            return Err(STALE);
        }
        Ok(())
    }

    /// The only supported 0703 here is a nonblocking query. No second
    /// scheduler token is allocated while the carrier is executing.
    pub fn invoke<const N: usize>(
        &mut self,
        thread: &Carrier,
        s: &mut Space<N>,
        req: Request,
    ) -> Result<Reply> {
        thread.execution(thread.current, State::Running)?;
        let (oid, id) = thread.owner.ok_or(DENIED)?;
        self.check(s)?;
        if id.principal != self.owner
            || s.partition() != id.partition
            || require(s, id.space_h, 4, Q)?.oid != oid
            || require(s, id.thread_h, 5, WAIT)?.oid != thread.current.oid
        {
            return Err(DENIED);
        }
        let [a, b, c, z] = req.args;
        if req.number != INVOKE || z != 0 {
            return Err(INVALID);
        }
        match req.method {
            0x503 if req.handle == id.thread_h => self.arm(s, a, b, c),
            0x702 | 0x703 if req.handle == self.handle => {
                if require(s, self.handle, 7, WAIT)?.branch != self.grant.branch {
                    return Err(STALE);
                }
                if req.method == 0x702 {
                    if [a, b, c] != [0; 3] {
                        return Err(INVALID);
                    }
                    return self.event.peek(s, self.handle);
                }
                if c != 0 {
                    return Err(UNSUPPORTED);
                }
                match self.event.wait(s, self.handle, a, b, 0, 0)? {
                    Wait::Ready(reply) => Ok(reply),
                    Wait::Sleeping(_) => unreachable!(),
                }
            }
            _ => Err(DENIED),
        }
    }

    fn arm<const N: usize>(
        &mut self,
        s: &mut Space<N>,
        ticket: u64,
        h: u64,
        mask: u64,
    ) -> Result<Reply> {
        self.check(s)?;
        let v = require(s, h, 7, SIGNAL)?;
        if h != self.handle || v != self.grant || mask & !self.allowed != 0 {
            return Err(DENIED);
        }
        if mask == 0 {
            return Err(INVALID);
        }
        let ready = s.ticket_ready(self.owner, ticket)?;
        let other = self.active.as_ref().is_some_and(|r| r.ticket != ticket);
        if other && !ready {
            return Err(NO_RESOURCE);
        }
        // A different pending ticket still owns its reserved increment.
        if self.event.peek(s, h)?.2 >= u64::MAX - u64::from(other) {
            return Err(EXHAUSTED);
        }
        if ready {
            s.progress(self.owner, ticket)?;
            self.event.signal(s, h, self.allowed, mask)?;
            if !other {
                self.cancel(s)?;
            }
        } else if let Some(binding) = &mut self.active {
            binding.mask = mask;
        } else {
            self.active = Some(Binding {
                ticket,
                mask,
                pin: s.admit(h, SIGNAL)?,
            });
        }
        Ok(Reply(0, 0, 0))
    }

    /// Drive on every release of a local drain dependency, including while
    /// 0501 is asleep. Commit the ticket before signalling and before Ready.
    pub fn publish<const N: usize>(&mut self, s: &mut Space<N>) -> Result<Option<u64>> {
        self.check(s)?;
        let Some(binding) = &self.active else {
            return Ok(None);
        };
        if s.lookup(self.handle) != Ok(self.grant) {
            self.cancel(s)?;
            return Ok(None);
        }
        let result = match s.progress(self.owner, binding.ticket) {
            Ok(()) => self
                .event
                .signal(s, self.handle, self.allowed, binding.mask)
                .map(Some),
            Err(AGAIN) => return Ok(None),
            Err(e) => Err(e),
        };
        self.cancel(s)?;
        result
    }

    /// Revocation detaches the subscription, never the ticket or its uses.
    pub fn cancel<const N: usize>(&mut self, s: &mut Space<N>) -> Result<()> {
        self.check(s)?;
        if let Some(binding) = self.active.take() {
            s.complete(binding.pin)?;
        }
        Ok(())
    }

    pub fn pending(&self) -> bool {
        self.active.is_some()
    }

    pub fn peek<const N: usize>(&self, s: &Space<N>) -> Result<Reply> {
        self.check(s)?;
        self.event.peek(s, self.handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cspace::REVOKED;

    #[test]
    fn unrelated_ticket_checks_precede_subscription_capacity() {
        let mut s = Space::<4>::new(1);
        let mut watch = Watch::create(&mut s, 7, 4, 40).unwrap();
        for h in 1..=3 {
            s.install(h, 10 + h, 5, WAIT | SIGNAL, true).unwrap();
        }
        let a = s.admit(1, SIGNAL).unwrap();
        let b = s.admit(2, SIGNAL).unwrap();
        let ta = s.restrict(7, 1, WAIT).unwrap();
        let tb = s.restrict(7, 2, WAIT).unwrap();
        let foreign = s.restrict(8, 3, WAIT).unwrap();
        watch.arm(&mut s, ta, 4, 2).unwrap();
        assert_eq!(watch.arm(&mut s, foreign, 1, 0), Err(WRONG_TYPE));
        assert_eq!(watch.arm(&mut s, foreign, 4, 1), Err(STALE));
        assert_eq!(watch.arm(&mut s, tb, 4, 1), Err(NO_RESOURCE));
        assert_eq!(watch.peek(&s), Ok(Reply(0, 0, 1)));
        s.complete(b).unwrap();
        s.progress(7, tb).unwrap();
        assert_eq!(watch.arm(&mut s, tb, 4, 1), Ok(Reply(0, 0, 0)));
        assert_eq!(watch.peek(&s), Ok(Reply(0, 1, 2)));
        s.finish(7, tb).unwrap();
        assert_eq!(watch.arm(&mut s, tb, 4, 1), Err(STALE));
        assert!(watch.pending());
        s.complete(a).unwrap();
        assert_eq!(watch.publish(&mut s), Ok(Some(3)));
        assert_eq!(watch.peek(&s), Ok(Reply(0, 3, 3)));
        assert!(!watch.pending());
        s.finish(7, ta).unwrap();
        s.finish(8, foreign).unwrap();
    }

    #[test]
    fn notification_revocation_releases_pin_and_never_targets_reuse() {
        let mut s = Space::<4>::new(1);
        s.install(1, 10, 5, WAIT | SIGNAL, true).unwrap();
        s.install(4, 11, 7, SIGNAL | WAIT | 8, false).unwrap();
        let mut w = Watch::new(&mut s, 7, 4, 3).unwrap();
        let pin = s.admit(1, SIGNAL).unwrap();
        let ticket = s.restrict(7, 1, WAIT).unwrap();
        w.arm(&mut s, ticket, 4, 1).unwrap();
        assert_eq!(w.arm(&mut s, ticket, 4, 4), Err(DENIED));
        let revoke = s.revoke(7, 4).unwrap();
        assert_eq!(s.progress(7, revoke), Err(AGAIN));
        assert_eq!(w.arm(&mut s, ticket, 4, 2), Err(REVOKED));
        assert_eq!(w.publish(&mut s), Ok(None));
        s.finish(7, revoke).unwrap();
        assert_eq!(s.install(4, 12, 7, WAIT | SIGNAL, false), Err(STALE));
        s.install(8, 12, 7, WAIT | SIGNAL, false).unwrap();
        let fresh = Watch::new(&mut s, 7, 8, 3).unwrap();
        s.complete(pin).unwrap();
        assert_eq!(w.publish(&mut s), Ok(None));
        assert_eq!(w.arm(&mut s, ticket, 8, 1), Err(DENIED));
        assert_eq!(fresh.peek(&s), Ok(Reply(0, 0, 1)));
        s.finish(7, ticket).unwrap();
    }

    #[test]
    fn full_use_table_and_owner_loss_do_not_consume_the_ticket() {
        let mut s = Space::<2>::new(1);
        s.install(1, 11, 7, SIGNAL | WAIT, false).unwrap();
        s.install(2, 10, 5, WAIT | SIGNAL, true).unwrap();
        let mut w = Watch::new(&mut s, 7, 1, 3).unwrap();
        let pin = s.admit(2, SIGNAL).unwrap();
        let ticket = s.restrict(7, 2, WAIT).unwrap();
        let occupied = s.admit(1, WAIT).unwrap();
        assert_eq!(w.arm(&mut s, ticket, 1, 1), Err(NO_RESOURCE));
        assert_eq!(w.peek(&s), Ok(Reply(0, 0, 1)));
        s.complete(occupied).unwrap();
        w.arm(&mut s, ticket, 1, 2).unwrap();
        w.arm(&mut s, ticket, 1, 3).unwrap();
        assert_eq!(w.arm(&mut s, ticket, 1, 4), Err(DENIED));
        assert!(w.pending());
        w.cancel(&mut s).unwrap();
        assert!(!w.pending());
        assert_eq!(s.finish(7, ticket), Err(AGAIN));
        s.complete(pin).unwrap();
        assert_eq!(w.publish(&mut s), Ok(None));
        assert_eq!(w.peek(&s), Ok(Reply(0, 0, 1)));
        s.finish(7, ticket).unwrap();
    }
}
