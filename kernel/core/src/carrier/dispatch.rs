//! One boot-only, single-partition Direct Dispatch endpoint (§20.2).
//! Only the protected scheduler may supply the current native thread/space.
//! There is no wire opcode or module-provided identity. The adapter holds
//! exclusive access to the slot and both spaces at the commit point.
use super::*;
use crate::{
    cspace::{EndpointAccess, EndpointClient, EndpointLease},
    invoke::Reply,
    ipc::Channel,
};
use core::sync::atomic::{AtomicBool, Ordering, fence};

const ENDPOINT: u64 = 0x4001_0000;
const LOCAL: u64 = 4;
/// One pinned session, no queue. The boot experiment closes admission
/// permanently after the late, cancelled, early and abandoned submissions.
pub const REQUESTS: u64 = 4;
const TIMEOUT: i64 = -12;
static RESERVED: AtomicBool = AtomicBool::new(false);

/// The boot registry alone owns this endpoint. There is one signed
/// protocol and one method taking and returning exactly one scalar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub protocol: u64,
    pub method: u64,
    pub binding: u64,
    pub service: u64,
    pub generation: u64,
}
/// Fixed-width service input. The adapter supplies the execution records
/// and the admission clock separately from the caller's snapshot.
pub struct Submission {
    session: Session,
    wait: u64,
    value: u64,
    deadline: u64,
}
impl Session {
    pub fn submission(self, wait: u64, value: u64, deadline: u64) -> Submission {
        Submission {
            session: self,
            wait,
            value,
            deadline,
        }
    }
}

pub const PROTOCOL: u64 = u64::from_le_bytes(*b"recv-v01");

/// Verified snapshot passed to the target adapter, never an authority.
/// The sender cannot supply the origin, protection label or internal ID.
#[derive(Debug, PartialEq, Eq)]
pub struct Delivery {
    pub principal: u64,
    pub partition: u64,
    pub tag: u64,
    pub thread: u64,
    pub execution: u64,
    pub epoch: u64,
    pub serial: u64,
    pub input: u64,
}

pub struct Party<'a> {
    pub thread: &'a Carrier,
    pub space: &'a mut Space<4>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct IdentityKey {
    principal: u64,
    partition: u64,
    space_oid: u64,
    space_instance: u64,
    thread: u64,
    execution: u64,
    cpu: u64,
}

impl Party<'_> {
    fn identify(&self, state: State) -> Result<IdentityKey> {
        let t = self.thread;
        let (space_oid, id) = t.owner.ok_or(DENIED)?;
        if t.state != state
            || t.pending.is_some()
            || (state == State::Running && t.remaining == 0)
            || self.space.identity() == 0
            || self.space.partition() != id.partition
            || require(self.space, id.space_h, 4, Q)?.oid != space_oid
            || require(self.space, id.thread_h, 5, Q)?.oid != t.current.oid
        {
            return Err(DENIED);
        }
        Ok(IdentityKey {
            principal: id.principal,
            partition: id.partition,
            space_oid,
            space_instance: self.space.identity(),
            thread: t.current.oid,
            execution: t.current.generation,
            cpu: t.current.cpu,
        })
    }
}

struct Side {
    key: IdentityKey,
    client: EndpointClient,
}
impl Side {
    fn check(&self, p: &Party<'_>, state: State) -> Result<()> {
        if p.identify(state)? != self.key {
            return Err(STALE);
        }
        Ok(())
    }
    fn pin(&self, p: &mut Party<'_>, access: EndpointAccess) -> Result<EndpointLease> {
        p.space
            .admit_endpoint(self.key.principal, &self.client, ENDPOINT, access)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Posted,
    Sent,
    Cancelling,
    Cancelled,
    Taken,
    Abandoning,
    Abandoned,
    Replied,
    Done,
}

/// Never recycled, even if either CSpace goes away. In particular there
/// is no way to turn this endpoint back into a queued or Call endpoint.
pub struct Dispatch {
    sender: Side,
    receiver: Side,
    session: Session,
    phase: Phase,
    receive_wait: u64,
    send_wait: u64,
    serial: u64,
    input: u64,
    output: u64,
    send_pin: Option<EndpointLease>,
    receive_pin: Option<EndpointLease>,
}

impl Dispatch {
    /// Must run before either 040A thread is first activated. The private
    /// Channel exists only during the actual BindReceiver transaction.
    /// Its sole management handle is closed before publishing the route.
    pub fn bind(
        manager: &mut Space<256>,
        spaces: [u64; 2],
        a: Party<'_>,
        b: Party<'_>,
    ) -> Result<Self> {
        if RESERVED.swap(true, Ordering::AcqRel) {
            return Err(BUSY);
        }
        // Any setup failure retires the reserved object rather than
        // allowing a second issuer to reuse a partially published OID.
        Self::bind_once(manager, spaces, a, b)
    }
    fn bind_once(
        manager: &mut Space<256>,
        spaces: [u64; 2],
        a: Party<'_>,
        b: Party<'_>,
    ) -> Result<Self> {
        a.space.ensure_instance()?;
        b.space.ensure_instance()?;
        let x = a.identify(State::Ready)?;
        let y = b.identify(State::Ready)?;
        if x.space_oid == y.space_oid
            || x.space_instance == y.space_instance
            || x.principal == y.principal
            || x.thread == y.thread
            || x.partition != y.partition
            || x.cpu != y.cpu
            || x.partition != 1
            || !a.thread.initial
            || !b.thread.initial
        {
            return Err(DENIED);
        }
        let [sender_h, space_h] = spaces;
        if require(manager, sender_h, 4, Q | BIND)?.oid != x.space_oid {
            return Err(DENIED);
        }
        let (_, id) = a.thread.owner.ok_or(DENIED)?;
        let notify = require(a.space, id.notify_h, 7, Q | WAIT)?.oid;
        let admin = manager.free_handle()?;
        manager.install(admin, ENDPOINT, 6, CTL | BIND, false)?;
        let mut ids = 0;
        let bind = (|| {
            let mut channel =
                Channel::<8, 4>::new(a.space, x.principal, ENDPOINT, 1, &mut ids, 1, notify)?;
            channel.bind_receiver(manager, admin, space_h, y.space_oid, b.space)
        })();
        manager.close(admin)?;
        let Reply(0, binding, 0) = bind? else {
            return Err(DENIED);
        };
        a.space.install(LOCAL, ENDPOINT, 6, Q | 1 << 10, false)?;
        if let Err(e) = b.space.install(LOCAL, ENDPOINT, 6, Q | 1 << 11, false) {
            a.space.close(LOCAL)?;
            return Err(e);
        }
        Ok(Self {
            sender: Side {
                key: x,
                client: a.space.endpoint_client(x.principal, LOCAL)?,
            },
            receiver: Side {
                key: y,
                client: b.space.endpoint_client(y.principal, LOCAL)?,
            },
            session: Session {
                protocol: PROTOCOL,
                method: 1,
                binding,
                service: y.space_oid,
                generation: y.space_instance,
            },
            phase: Phase::Idle,
            receive_wait: 0,
            send_wait: 0,
            serial: 0,
            input: 0,
            output: 0,
            send_pin: None,
            receive_pin: None,
        })
    }
    pub fn session(&self) -> Session {
        self.session
    }

    pub fn post(&mut self, mut b: Party<'_>, wait: u64) -> Result<()> {
        self.receiver.check(&b, State::Running)?;
        if self.serial >= REQUESTS {
            return Err(STALE);
        }
        if !matches!(self.phase, Phase::Idle | Phase::Done) {
            return Err(BUSY);
        }
        if wait <= self.receive_wait {
            return Err(STALE);
        }
        self.receive_pin = Some(self.receiver.pin(&mut b, EndpointAccess::Receive)?);
        self.receive_wait = wait;
        self.phase = Phase::Posted;
        Ok(())
    }
    pub fn withdraw(&mut self, b: Party<'_>, wait: u64) -> Result<()> {
        self.receiver.check(&b, State::Running)?;
        if self.phase != Phase::Posted || wait != self.receive_wait {
            return Err(STALE);
        }
        b.space
            .complete_endpoint(self.receive_pin.as_ref().ok_or(STALE)?)?;
        self.receive_pin = None;
        self.phase = Phase::Idle;
        Ok(())
    }

    /// A is running, B has stopped at its registered receive checkpoint.
    /// There is only one precharged delivery, reply and completion record.
    pub fn send(
        &mut self,
        mut a: Party<'_>,
        mut b: Party<'_>,
        request: Submission,
        now: u64,
    ) -> Result<()> {
        let Submission {
            session,
            wait,
            value,
            deadline,
        } = request;
        self.sender.check(&a, State::Running)?;
        self.receiver.check(&b, State::Stopped)?;
        if session != self.session || wait <= self.send_wait {
            return Err(STALE);
        }
        if deadline != 0 {
            // This first route accepts try-only submissions, never a
            // deadline it cannot propagate through to late completion.
            return Err(if now >= deadline {
                TIMEOUT
            } else {
                crate::invoke::UNSUPPORTED
            });
        }
        if self.phase != Phase::Posted {
            return Err(if self.phase == Phase::Idle {
                AGAIN
            } else {
                BUSY
            });
        }
        let tx = self.sender.pin(&mut a, EndpointAccess::Send)?;
        let rx = match self.receiver.pin(&mut b, EndpointAccess::Receive) {
            Ok(lease) => lease,
            Err(e) => {
                a.space.complete_endpoint(&tx)?;
                return Err(e);
            }
        };
        // Fresh check above covers every source. Replace the registration
        // lease without ever leaving the target or request unpinned.
        b.space
            .complete_endpoint(self.receive_pin.as_ref().ok_or(STALE)?)?;
        self.receive_pin = Some(rx);
        self.send_pin = Some(tx);
        self.send_wait = wait;
        self.serial += 1; // Bounded by post, unique within this execution epoch.
        self.input = value;
        fence(Ordering::Release);
        self.phase = Phase::Sent;
        Ok(())
    }

    /// Cancellation after admission wins only before B claims the input.
    /// It is an intent, never a lease release or a synthetic reply.
    pub fn cancel(&mut self, a: Party<'_>, wait: u64) -> Result<()> {
        self.sender.check(&a, State::Running)?;
        if self.phase != Phase::Sent || wait != self.send_wait {
            return Err(STALE);
        }
        self.phase = Phase::Cancelling;
        Ok(())
    }

    /// Only the original receiver may discharge its claim. No callback or
    /// user stack is involved and the submitting wait stays pinned.
    pub fn acknowledge_cancel(&mut self, b: Party<'_>, session: Session, wait: u64) -> Result<()> {
        self.receiver.check(&b, State::Running)?;
        if self.phase != Phase::Cancelling || session != self.session || wait != self.receive_wait {
            return Err(STALE);
        }
        b.space
            .complete_endpoint(self.receive_pin.as_ref().ok_or(STALE)?)?;
        self.receive_pin = None;
        self.input = 0;
        fence(Ordering::Release);
        self.phase = Phase::Cancelled;
        Ok(())
    }

    pub fn collect_cancelled(&mut self, a: Party<'_>, wait: u64) -> Result<()> {
        self.settle(a, wait, Phase::Cancelled)
    }

    pub fn take(&mut self, b: Party<'_>, session: Session, wait: u64) -> Result<Delivery> {
        self.receiver.check(&b, State::Running)?;
        if self.phase != Phase::Sent || wait != self.receive_wait || session != self.session {
            return Err(STALE);
        }
        fence(Ordering::Acquire);
        let key = self.sender.key;
        let tag = self.send_pin.as_ref().ok_or(STALE)?.view().tag;
        self.phase = Phase::Taken;
        Ok(Delivery {
            principal: key.principal,
            partition: key.partition,
            thread: key.thread,
            execution: key.execution,
            tag,
            epoch: 1,
            serial: self.serial,
            input: core::mem::take(&mut self.input),
        })
    }

    /// After Take the framework assumes responsibility for completion.
    /// B keeps its one-use reply and both leases remain live.
    pub fn abandon(&mut self, a: Party<'_>, wait: u64) -> Result<()> {
        self.sender.check(&a, State::Running)?;
        if self.phase != Phase::Taken || wait != self.send_wait {
            return Err(STALE);
        }
        self.phase = Phase::Abandoning;
        Ok(())
    }

    pub fn reply(&mut self, b: Party<'_>, wait: u64, value: u64) -> Result<()> {
        self.receiver.check(&b, State::Running)?;
        if !matches!(self.phase, Phase::Taken | Phase::Abandoning) || wait != self.receive_wait {
            return Err(STALE);
        }
        b.space
            .complete_endpoint(self.receive_pin.as_ref().ok_or(STALE)?)?;
        self.receive_pin = None;
        let completion = if self.phase == Phase::Abandoning {
            // Publish only the cleanup obligation, never the late value.
            Phase::Abandoned
        } else {
            self.output = value;
            Phase::Replied
        };
        fence(Ordering::Release);
        self.phase = completion;
        Ok(())
    }

    /// Only the original sender runtime can retire the abandoned wait.
    pub fn collect_abandoned(&mut self, a: Party<'_>, wait: u64) -> Result<()> {
        self.settle(a, wait, Phase::Abandoned)
    }

    pub fn collect(&mut self, a: Party<'_>, wait: u64) -> Result<u64> {
        self.settle(a, wait, Phase::Replied)?;
        Ok(core::mem::take(&mut self.output))
    }
    fn settle(&mut self, a: Party<'_>, wait: u64, expected: Phase) -> Result<()> {
        self.sender.check(&a, State::Running)?;
        if self.phase != expected || wait != self.send_wait {
            return Err(STALE);
        }
        fence(Ordering::Acquire);
        a.space
            .complete_endpoint(self.send_pin.as_ref().ok_or(STALE)?)?;
        self.send_pin = None;
        self.phase = Phase::Done;
        self.input = 0;
        Ok(())
    }
    pub fn drained(&self) -> bool {
        self.phase == Phase::Done
            && self.serial > 0
            && self.serial <= REQUESTS
            && self.input == 0
            && self.output == 0
            && self.send_pin.is_none()
            && self.receive_pin.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Actor(Carrier, Space<4>);
    impl Actor {
        fn new(n: u64) -> Self {
            let mut space = Space::new(1);
            space.install(1, 100 + n, 5, Q, true).unwrap();
            space.install(2, 200 + n, 4, Q, true).unwrap();
            space.install(3, 300 + n, 7, Q | WAIT, true).unwrap();
            let mut t = Carrier::new(space.lookup(1).unwrap()).unwrap();
            t.owner = Some((
                200 + n,
                Identity {
                    principal: n,
                    partition: 1,
                    thread_h: 1,
                    space_h: 2,
                    notify_h: 3,
                    invoke_va: 4,
                },
            ));
            t.state = State::Ready;
            t.current.cpu = 0;
            t.remaining = 100;
            Self(t, space)
        }
        fn as_state(&mut self, state: State) -> Party<'_> {
            self.0.state = state;
            Party {
                thread: &self.0,
                space: &mut self.1,
            }
        }
        fn run(&mut self) -> Party<'_> {
            self.as_state(State::Running)
        }
        fn stop(&mut self) -> Party<'_> {
            self.as_state(State::Stopped)
        }
    }

    #[test]
    fn wrong_manager_space_cannot_bind_a_registered_sender() {
        let (mut a, mut b) = (Actor::new(3), Actor::new(4));
        let mut m = Space::new(1);
        m.install(7, 205, 4, Q | BIND, true).unwrap();
        m.install(8, 204, 4, BIND, true).unwrap();
        assert_eq!(
            Dispatch::bind_once(
                &mut m,
                [7, 8],
                a.as_state(State::Ready),
                b.as_state(State::Ready)
            )
            .err(),
            Some(DENIED)
        );
        assert!(a.1.lookup(LOCAL).is_err() && b.1.lookup(LOCAL).is_err());
    }

    fn pair() -> (Dispatch, Actor, Actor) {
        let (mut a, mut b) = (Actor::new(3), Actor::new(4));
        let mut m = Space::new(1);
        m.install(7, 203, 4, Q | BIND, true).unwrap();
        m.install(8, 204, 4, BIND, true).unwrap();
        let d = Dispatch::bind_once(
            &mut m,
            [7, 8],
            a.as_state(State::Ready),
            b.as_state(State::Ready),
        )
        .unwrap();
        (d, a, b)
    }

    #[test]
    fn boot_endpoint_cannot_be_issued_twice() {
        let (mut a, mut b) = (Actor::new(3), Actor::new(4));
        let mut m = Space::new(1);
        m.install(7, 203, 4, Q | BIND, true).unwrap();
        m.install(8, 204, 4, BIND, true).unwrap();
        let mut bind = || {
            Dispatch::bind(
                &mut m,
                [7, 8],
                a.as_state(State::Ready),
                b.as_state(State::Ready),
            )
        };
        assert!(bind().is_ok());
        assert_eq!(bind().err(), Some(BUSY));
    }

    #[test]
    fn stale_service_timeout_and_withdraw_do_not_consume_a_slot() {
        let (mut d, mut a, mut b) = pair();
        let session = d.session();
        assert_eq!(d.post(a.run(), 1), Err(STALE));
        d.post(b.run(), 1).unwrap();
        d.withdraw(b.run(), 1).unwrap();
        assert_eq!(d.post(b.run(), 1), Err(STALE));
        assert_eq!(
            d.send(a.run(), b.stop(), session.submission(1, 11, 0), 1),
            Err(AGAIN)
        );
        d.post(b.run(), 2).unwrap();
        let stale = Session {
            generation: session.generation + 1,
            ..session
        };
        assert_eq!(
            d.send(a.run(), b.stop(), stale.submission(1, 11, 0), 1),
            Err(STALE)
        );
        assert_eq!(
            d.send(a.run(), b.stop(), session.submission(1, 11, 2), 2),
            Err(TIMEOUT)
        );
        assert_eq!(
            d.send(a.run(), b.stop(), session.submission(1, 11, 3), 2),
            Err(crate::invoke::UNSUPPORTED)
        );
        b.0.current.generation += 1;
        assert_eq!(
            d.send(a.run(), b.stop(), session.submission(1, 11, 0), 1),
            Err(STALE)
        );
        b.0.current.generation -= 1;
        d.send(a.run(), b.stop(), session.submission(1, 11, 0), 1)
            .unwrap();
        assert_eq!(d.withdraw(b.run(), 2), Err(STALE));
    }

    #[test]
    fn caller_needs_a_live_execution_and_the_original_space() {
        let (mut d, mut a, mut b) = pair();
        d.post(b.run(), 1).unwrap();
        let mut shadow = Actor::new(3);
        shadow.1.ensure_instance().unwrap();
        assert_eq!(
            d.send(shadow.run(), b.stop(), d.session().submission(1, 11, 0), 1),
            Err(STALE)
        );
        a.0.remaining = 0;
        assert_eq!(
            d.send(a.run(), b.stop(), d.session().submission(1, 11, 0), 1),
            Err(DENIED)
        );
        a.0.remaining = 10;
        a.1.restrict(3, LOCAL, Q).unwrap();
        assert_eq!(
            d.send(a.run(), b.stop(), d.session().submission(1, 11, 0), 1),
            Err(DENIED)
        );
        d.withdraw(b.run(), 1).unwrap();
    }

    #[test]
    fn removed_recv_rolls_back_the_send_lease() {
        let (mut d, mut a, mut b) = pair();
        d.post(b.run(), 2).unwrap();
        let rx = b.1.restrict(4, LOCAL, Q).unwrap();
        assert_eq!(
            d.send(a.run(), b.stop(), d.session().submission(1, 11, 0), 1),
            Err(DENIED)
        );
        assert_eq!(b.1.progress(4, rx), Err(AGAIN));
        d.withdraw(b.run(), 2).unwrap();
        assert_eq!(b.1.finish(4, rx), Ok(()));
        let ticket = a.1.restrict(3, LOCAL, Q).unwrap();
        assert_eq!(a.1.finish(3, ticket), Ok(()));
    }

    #[test]
    fn cancellation_is_two_sided_and_does_not_outlive_a_wait() {
        let (mut d, mut a, mut b) = pair();
        let s = d.session();
        for n in 1..=REQUESTS {
            d.post(b.run(), n).unwrap();
            assert_eq!(
                d.send(a.run(), b.stop(), s.submission(n - 1, 11, 0), 1),
                Err(STALE)
            );
            d.send(a.run(), b.stop(), s.submission(n, 11, 0), 1)
                .unwrap();
            assert_eq!(d.cancel(b.run(), n), Err(STALE));
            assert_eq!(d.cancel(a.run(), n - 1), Err(STALE));
            assert_eq!(d.abandon(a.run(), n), Err(STALE));
            if n == 2 {
                d.cancel(a.run(), n).unwrap();
                assert_eq!(d.cancel(a.run(), n), Err(STALE));
                assert_eq!(d.take(b.run(), s, n), Err(STALE));
                assert_eq!(d.collect_cancelled(a.run(), n), Err(STALE));
                assert_eq!(d.acknowledge_cancel(a.run(), s, n), Err(STALE));
                assert_eq!(d.acknowledge_cancel(b.run(), s, n - 1), Err(STALE));
                assert!(!d.drained());
                d.acknowledge_cancel(b.run(), s, n).unwrap();
                assert_eq!(d.reply(b.run(), n, 99), Err(STALE));
                assert_eq!(d.collect(a.run(), n), Err(STALE));
                assert_eq!(d.post(b.run(), n + 1), Err(BUSY));
                assert_eq!(d.collect_abandoned(a.run(), n), Err(STALE));
                d.collect_cancelled(a.run(), n).unwrap();
            } else if n == 4 {
                assert_eq!(d.take(b.run(), s, n).unwrap().serial, n);
                d.abandon(a.run(), n).unwrap();
                d.reply(b.run(), n, 42).unwrap();
                assert_eq!(d.collect(a.run(), n), Err(STALE));
                d.collect_abandoned(a.run(), n).unwrap();
            } else {
                assert_eq!(d.take(b.run(), s, n).unwrap().serial, n);
                assert_eq!(d.cancel(a.run(), n), Err(STALE));
                assert_eq!(d.acknowledge_cancel(b.run(), s, n), Err(STALE));
                d.reply(b.run(), n, 42).unwrap();
                assert_eq!(d.collect_cancelled(a.run(), n), Err(STALE));
                assert_eq!(d.abandon(a.run(), n), Err(STALE));
                assert_eq!(d.collect_abandoned(a.run(), n), Err(STALE));
                assert_eq!(d.collect(a.run(), n), Ok(42));
            }
            assert_eq!(d.collect_cancelled(a.run(), n), Err(STALE));
            assert!(d.drained());
        }
        assert_eq!(d.post(b.run(), REQUESTS + 1), Err(STALE));
    }

    #[test]
    fn takeover_requires_original_live_parties_and_distinct_waits() {
        let (mut d, mut a, mut b) = pair();
        let s = d.session();
        d.post(b.run(), 7).unwrap();
        d.send(a.run(), b.stop(), s.submission(8, 31, 0), 1)
            .unwrap();
        assert_eq!(d.take(b.run(), s, 7).unwrap().input, 31);
        assert_eq!(d.input, 0);
        assert_eq!(d.abandon(b.run(), 8), Err(STALE));
        assert_eq!(d.abandon(a.stop(), 8), Err(DENIED));
        assert_eq!(d.abandon(a.run(), 7), Err(STALE));
        a.0.current.generation += 1;
        assert_eq!(d.abandon(a.run(), 8), Err(STALE));
        a.0.current.generation -= 1;
        d.abandon(a.run(), 8).unwrap();
        assert_eq!(d.abandon(a.run(), 8), Err(STALE));
        assert_eq!(d.take(b.run(), s, 7), Err(STALE));
        assert_eq!(d.cancel(a.run(), 8), Err(STALE));
        assert_eq!(d.acknowledge_cancel(b.run(), s, 7), Err(STALE));
        assert_eq!(d.collect_abandoned(a.run(), 8), Err(STALE));
        assert_eq!(d.reply(a.run(), 7, 9), Err(STALE));
        assert_eq!(d.reply(b.run(), 8, 9), Err(STALE));
        b.0.current.generation += 1;
        assert_eq!(d.reply(b.run(), 7, 9), Err(STALE));
        b.0.current.generation -= 1;
        let tx = a.1.restrict(3, LOCAL, Q).unwrap();
        let rx = b.1.restrict(4, LOCAL, Q).unwrap();
        assert_eq!(a.1.progress(3, tx), Err(AGAIN));
        assert_eq!(b.1.progress(4, rx), Err(AGAIN));
        d.reply(b.run(), 7, u64::MAX).unwrap();
        assert_eq!((d.input, d.output), (0, 0));
        assert_eq!(d.reply(b.run(), 7, 42), Err(STALE));
        assert_eq!(b.1.finish(4, rx), Ok(()));
        assert_eq!(d.collect(a.run(), 8), Err(STALE));
        assert_eq!(d.collect_cancelled(a.run(), 8), Err(STALE));
        assert_eq!(d.collect_abandoned(b.run(), 8), Err(STALE));
        assert_eq!(d.collect_abandoned(a.run(), 7), Err(STALE));
        a.0.current.generation += 1;
        assert_eq!(d.collect_abandoned(a.run(), 8), Err(STALE));
        a.0.current.generation -= 1;
        assert_eq!(d.post(b.run(), 9), Err(BUSY));
        assert_eq!(a.1.progress(3, tx), Err(AGAIN));
        assert!(!d.drained());
        d.collect_abandoned(a.run(), 8).unwrap();
        assert_eq!(d.collect_abandoned(a.run(), 8), Err(STALE));
        assert_eq!(a.1.finish(3, tx), Ok(()));
        assert!(d.drained());
    }

    #[test]
    fn cancelling_preserves_both_pins_until_their_owners_settle() {
        let (mut d, mut a, mut b) = pair();
        let s = d.session();
        d.post(b.run(), 1).unwrap();
        d.send(a.run(), b.stop(), s.submission(1, 31, 0), 1)
            .unwrap();
        d.cancel(a.run(), 1).unwrap();
        let tx = a.1.restrict(3, LOCAL, Q).unwrap();
        let rx = b.1.restrict(4, LOCAL, Q).unwrap();
        assert_eq!(b.1.progress(4, rx), Err(AGAIN));
        assert_eq!(a.1.progress(3, tx), Err(AGAIN));
        d.acknowledge_cancel(b.run(), s, 1).unwrap();
        assert_eq!(b.1.finish(4, rx), Ok(()));
        assert_eq!(a.1.progress(3, tx), Err(AGAIN));
        d.collect_cancelled(a.run(), 1).unwrap();
        assert_eq!(a.1.finish(3, tx), Ok(()));
        assert!(d.drained());
    }

    #[test]
    fn admitted_work_finishes_once_after_both_rights_are_restricted() {
        let (mut d, mut a, mut b) = pair();
        let s = d.session();
        d.post(b.run(), 7).unwrap();
        d.send(a.run(), b.stop(), s.submission(8, 31, 0), 1)
            .unwrap();
        assert_eq!(
            d.send(a.run(), b.stop(), s.submission(9, 32, 0), 1),
            Err(BUSY)
        );
        let tx = a.1.restrict(3, LOCAL, Q).unwrap();
        let rx = b.1.restrict(4, LOCAL, Q).unwrap();
        assert_eq!(a.1.progress(3, tx), Err(AGAIN));
        assert_eq!(b.1.progress(4, rx), Err(AGAIN));
        let got = d.take(b.run(), s, 7).unwrap();
        assert_eq!(
            got,
            Delivery {
                principal: 3,
                partition: 1,
                thread: 103,
                execution: 1,
                tag: 0,
                epoch: 1,
                serial: 1,
                input: 31
            }
        );
        assert_eq!(d.take(b.run(), s, 7), Err(STALE));
        assert_eq!(d.reply(a.run(), 7, 9), Err(STALE));
        d.reply(b.run(), 7, 42).unwrap();
        assert_eq!(d.reply(b.run(), 7, 43), Err(STALE));
        assert_eq!(b.1.finish(4, rx), Ok(()));
        assert_eq!(d.collect(a.run(), 9), Err(STALE));
        assert_eq!(d.collect(a.run(), 8), Ok(42));
        assert_eq!(d.collect(a.run(), 8), Err(STALE));
        assert_eq!(a.1.finish(3, tx), Ok(()));
        assert!(d.drained());
    }
}
