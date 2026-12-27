//! ABI 1 register dispatch for one pair of unprivileged subjects. The
//! scheduler serializes both windows with the endpoint and its completion
//! notification. No request may choose the running principal or its space.

mod calls;
use super::{Channel, Control, RECV, Receiver, Record, SEND, WAIT, Wait, expired};
use crate::{
    boot::BootInfo,
    cspace::{AGAIN, Space},
    invoke::{
        Context, DENIED, INVALID, INVOKE, Reply, Request, UNSUPPORTED, USER_NOTIFY, USER_SELF,
        UserRole, WRONG_TYPE,
    },
};
pub use calls::{CALL_FEATURE, Dispatch, Execution};

pub const SEND_HANDLE: u64 = 0x46;
pub const RECEIVE_HANDLE: u64 = 0x47;
pub const TAGGED_SEND_HANDLE: u64 = 0x49;
const ENDPOINT: u64 = 0x3001;
pub const DATA_SEND_HANDLE: u64 = 0x4a;
pub const DATA_RECEIVE_HANDLE: u64 = 0x4b;
pub const CAPACITY: usize = 16;

/// Input always comes from a bounded copy, after the adapter has performed
/// acquire synchronization. The output refers only to the kernel RX alias.
pub trait Window {
    fn sqe(&self, slot: usize) -> Record;
    fn input(&self) -> Control;
    fn output(&mut self) -> &mut Control;
}

pub struct Pair<'a> {
    channel: Channel<'a, CAPACITY, 16>,
    receiver: Space<16>,
    calls: calls::State,
}

impl<'a> Pair<'a> {
    /// Caller supplies a fresh sender space and the persistent reply counter.
    /// All resources stay private until both grants have been installed.
    pub fn new(sender: &'a mut Space<16>, replies: &'a mut u64) -> Result<Self, i64> {
        Self::bind(sender, replies, ENDPOINT)
    }

    fn bind(sender: &'a mut Space<16>, replies: &'a mut u64, oid: u64) -> Result<Self, i64> {
        let mut receiver = UserRole::Receiver.space()?;
        let notification = sender.lookup(USER_NOTIFY)?.oid;
        receiver.install(RECEIVE_HANDLE, oid, 6, RECV, false)?;
        sender.install(SEND_HANDLE, oid, 6, SEND, false)?;
        // §13's Short sender uses the same endpoint with a nonzero tag.
        // Never publish the constructor's CTL/DUP authority to either user.
        let issuer = 0x48;
        sender.install(issuer, oid, 6, SEND | 16 | 2, false)?;
        let grant = sender.derive_at(issuer, SEND, 9, Some(TAGGED_SEND_HANDLE));
        sender.close(issuer)?;
        grant?;
        let mut channel = Channel::new(
            sender,
            UserRole::Sender.principal(),
            oid,
            1,
            replies,
            CAPACITY,
            notification,
        )?;
        let calls = calls::State::bind(&mut channel, &mut receiver)?;
        Ok(Self {
            channel,
            receiver,
            calls,
        })
    }

    /// Trusted construction only. Install a second ordinary queue in the
    /// same protected receiver instance. No SEND, RECV or management right
    /// can be minted from an SQE. A failed construction must be discarded.
    pub fn bind_data(&mut self) -> Result<(), i64> {
        let c = &mut self.channel;
        if !(ENDPOINT + 1..=ENDPOINT + 64).contains(&c.oid)
            || c.ordinary.is_some()
            || c.head != c.ack
            || c.closed
            || self.calls.retired.iter().any(|&b| b)
        {
            return Err(DENIED);
        }
        let oid = c.oid + 0x100;
        self.receiver
            .install(DATA_RECEIVE_HANDLE, oid, 6, RECV, false)?;
        c.sender.install(DATA_SEND_HANDLE, oid, 6, SEND, false)?;
        c.ordinary = Some(oid);
        Ok(())
    }

    /// Prefer the older accepted record while both services are available.
    /// A blocked primary still leaves the independent data queue runnable.
    pub fn next_receiver(&self, primary_blocked: bool) -> Option<u64> {
        let ch = &self.channel;
        let first = if primary_blocked {
            None
        } else {
            ch.queues[0].first
        };
        match (first, ch.queues[1].first) {
            (None, None) => None,
            (None, Some(_)) => Some(DATA_RECEIVE_HANDLE),
            (Some(a), Some(b))
                if super::word(&ch.requests[b].receive, 0)
                    < super::word(&ch.requests[a].receive, 0) =>
            {
                Some(DATA_RECEIVE_HANDLE)
            }
            _ => Some(RECEIVE_HANDLE),
        }
    }

    /// Both subjects are stopped and the service has withdrawn its wait.
    /// Stop both grants and settle any accepted suffix before slot reuse.
    pub fn retire_application(&mut self) -> Result<(), i64> {
        if self.calls.retired[UserRole::Sender as usize] {
            return Ok(());
        }
        self.retire(UserRole::Receiver)?;
        self.retire(UserRole::Sender)?;
        self.channel.close_queues();
        Ok(())
    }

    /// Construct a clean per-thread endpoint at the parent's acknowledged
    /// cursor. Only the one stopped fork request is then submitted to it.
    /// Outstanding operations and reply tokens never cross the fork.
    pub fn child(
        sender: &'a mut Space<16>,
        replies: &'a mut u64,
        sequence: u64,
        epoch: u64,
    ) -> Result<Self, i64> {
        Self::at(sender, replies, sequence, epoch, ENDPOINT)
    }

    /// The kernel reserves one private object per live Native thread slot.
    /// Only the scheduler supplies slot, never a user register or SQE.
    pub fn application(
        sender: &'a mut Space<16>,
        replies: &'a mut u64,
        slot: u64,
        sequence: u64,
        epoch: u64,
    ) -> Result<Self, i64> {
        if !(1..=64).contains(&slot) {
            return Err(INVALID);
        }
        Self::at(sender, replies, sequence, epoch, ENDPOINT + slot)
    }

    fn at(
        sender: &'a mut Space<16>,
        replies: &'a mut u64,
        sequence: u64,
        epoch: u64,
        oid: u64,
    ) -> Result<Self, i64> {
        if epoch == 0 || sequence == u64::MAX {
            return Err(INVALID);
        }
        let mut next = Self::bind(sender, replies, oid)?;
        next.channel.epoch = epoch;
        next.channel.head = sequence;
        next.channel.tail = sequence;
        next.channel.ack = sequence;
        Ok(next)
    }

    /// Replace a stopped application. The old space and all its private
    /// queue state are discarded, keeping the monotone reply namespace.
    pub fn restart(self) -> Result<Self, i64> {
        self.replace(1)
    }

    /// Reuse the allocation only after its previous thread is stopped.
    /// Old acknowledgements and notifications cannot address this channel.
    pub fn reopen(self, epoch: u64) -> Result<Self, i64> {
        if epoch == 0 {
            return Err(INVALID);
        }
        if epoch <= self.channel.epoch {
            return Err(crate::cspace::STALE);
        }
        self.replace(epoch)
    }

    fn replace(self, epoch: u64) -> Result<Self, i64> {
        let sender = self.channel.sender;
        *sender = UserRole::Sender.space()?;
        let mut next = Self::bind(sender, self.channel.replies, self.channel.oid)?;
        next.channel.epoch = epoch;
        Ok(next)
    }

    pub fn cursors(&self) -> (u64, u64, u64, u64) {
        self.channel.cursors()
    }

    pub fn completion(&self, seq: u64) -> Option<&Record> {
        self.channel.completion(seq)
    }

    fn space(&mut self, role: UserRole) -> &mut Space<16> {
        match role {
            UserRole::Sender => self.channel.sender,
            UserRole::Receiver => &mut self.receiver,
        }
    }

    pub fn is_self(&mut self, role: UserRole, handle: u64) -> bool {
        handle == USER_SELF && self.space(role).lookup(handle).is_ok_and(|v| v.ty == 5)
    }

    /// Commit under exclusive ownership. The adapter publishes any new CQEs
    /// and cursors before making either subject runnable or dropping the lock.
    pub fn invoke(
        &mut self,
        boot: &BootInfo<'_>,
        role: UserRole,
        req: Request,
        ticks: u64,
        window: &mut impl Window,
    ) -> Reply {
        if let Err(code) = self.runnable(role) {
            return Reply::error(code);
        }
        let op = req.method as u32;
        if req.number != INVOKE || !matches!(op, 0x510..=0x512 | 0x601..=0x604 | 0x702..=0x703) {
            return boot.invoke(
                Context::User(self.space(role), role),
                req,
                ticks,
                window.output(),
            );
        }
        self.dispatch(role, req, boot.now_ns(ticks), window)
            .unwrap_or_else(Reply::error)
    }

    fn dispatch(
        &mut self,
        role: UserRole,
        req: Request,
        now: u64,
        window: &mut impl Window,
    ) -> Result<Reply, i64> {
        let h = req.handle;
        let op = req.method as u32;
        let v = self.space(role).lookup(h)?;
        if u32::from(v.ty) != op >> 8 {
            return Err(WRONG_TYPE);
        }
        match op >> 8 {
            5 if h != USER_SELF => return Err(DENIED),
            6 if v.rights & RECV == 0 || role != UserRole::Receiver => return Err(DENIED),
            7 if v.rights & WAIT == 0 => return Err(DENIED),
            _ => (),
        }
        if req.method >> 32 != 0 {
            return Err(INVALID);
        }
        if role == UserRole::Receiver && op >> 8 != 6 {
            return Err(UNSUPPORTED);
        }
        let [a, b, c, d] = req.args;
        let ep = Receiver {
            space: &self.receiver,
            h,
            principal: UserRole::Receiver.principal(),
            instance: self.calls.generation,
        };
        let ch = &mut self.channel;
        match op {
            0x510 if d == 0 => Ok(ch.submit(a, b, c, now, |i| window.sqe(i))),
            0x511 if c | d == 0 => ch.ack(a, b),
            0x512 if c | d == 0 => ch.cancel(a, b).map(|_| Reply(0, 0, 0)),
            0x601 if c | d == 0 => {
                let result = ch.take(ep, a, now, window.output());
                match result {
                    Err(AGAIN) if expired(b, now) => Err(super::TIMEOUT),
                    Err(AGAIN) if b != 0 => Err(UNSUPPORTED),
                    other => other,
                }
            }
            0x602 => {
                let input = (d != 0 && d <= 64).then(|| window.input());
                ch.reply(ep, a, b, c, d, input.as_ref())
                    .map(|_| Reply(0, 0, 0))
            }
            0x603 if b | c | d == 0 => ch.check(ep, a, now),
            0x604 if c | d == 0 => ch.abort(ep, a, b).map(|_| Reply(0, 0, 0)),
            0x702 if a | b | c | d == 0 => ch.completion.peek(ch.sender, h),
            0x703 if d == 0 => {
                // This adapter has no timed sleep queue. Never leave a
                // registration live when returning to userspace.
                match ch.completion.wait(ch.sender, h, a, b, 0, now) {
                    Ok(Wait::Ready(r)) => Ok(r),
                    Ok(Wait::Sleeping(_)) => unreachable!(),
                    Err(AGAIN) if expired(c, now) => Err(super::TIMEOUT),
                    Err(AGAIN) if c != 0 => Err(UNSUPPORTED),
                    Err(code) => Err(code),
                }
            }
            _ => Err(INVALID),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cspace::STALE;

    fn send(h: u64, cookie: u64) -> Record {
        let mut r = [0; 128];
        r[..8].copy_from_slice(&h.to_le_bytes());
        r[8..16].copy_from_slice(&cookie.to_le_bytes());
        r
    }

    #[test]
    fn ordinary_routes_check_each_sqe_and_use_one_completion_order() {
        let mut sender = UserRole::Sender.space().unwrap();
        let mut replies = 10;
        let mut pair = Pair::application(&mut sender, &mut replies, 1, 0, 1).unwrap();
        let req = |h: u64, cookie| send(h, cookie);
        assert_eq!(
            pair.channel
                .submit(1, 0, 1, 0, |_| req(DATA_SEND_HANDLE, 1)),
            Reply(crate::invoke::BAD_HANDLE, 0, 0)
        );
        pair.bind_data().unwrap();
        assert_eq!(pair.bind_data(), Err(DENIED));
        let primary = Receiver {
            space: &pair.receiver,
            h: RECEIVE_HANDLE,
            principal: 3,
            instance: pair.calls.generation,
        };
        let secondary = Receiver {
            h: DATA_RECEIVE_HANDLE,
            ..primary
        };
        let c = &mut pair.channel;
        assert_ne!(c.oid, c.ordinary.unwrap());
        assert_eq!(
            c.submit(1, 0, 2, 0, |i| req(
                if i == 0 {
                    SEND_HANDLE
                } else {
                    DATA_SEND_HANDLE
                },
                1
            )),
            Reply(crate::cspace::BUSY, 1, 1)
        );
        assert_eq!(
            c.submit(1, 1, 3, 0, |i| req(
                if i % 2 == 0 {
                    SEND_HANDLE
                } else {
                    DATA_SEND_HANDLE
                },
                1 + i as u64
            )),
            Reply(0, 3, 4)
        );
        let mut data = [0; 1024];
        assert_eq!(c.take(primary, 1, 0, &mut data), Ok(Reply(0, 1, 1)));
        assert_eq!(super::super::word(&data, 32), 11);
        assert_eq!(c.take(secondary, 7, 0, &mut data), Ok(Reply(0, 2, 0)));
        assert_eq!(super::super::word(&data, 32), 12);
        assert_eq!(super::super::word(&data, 160), 14);
        assert_eq!(c.check(primary, 12, 0), Err(DENIED));
        assert_eq!(c.reply(primary, 12, 0, 0, 0, None), Err(DENIED));
        assert_eq!(c.abort(secondary, 11, 1), Err(DENIED));
        let stale = Receiver {
            instance: secondary.instance + 1,
            ..secondary
        };
        assert_eq!(c.reply(stale, 12, 0, 0, 0, None), Err(STALE));
        c.reply(secondary, 14, 0, 4, 0, None).unwrap();
        assert_eq!(c.reply(secondary, 14, 0, 4, 0, None), Err(STALE));
        c.cancel(1, 3).unwrap();
        assert_eq!(c.take(primary, 1, 0, &mut data), Err(AGAIN));
        c.reply(primary, 11, 0, 1, 0, None).unwrap();
        c.reply(secondary, 12, 0, 2, 0, None).unwrap();
        for (i, cookie) in [4, 3, 1, 2].into_iter().enumerate() {
            let record = c.completion(i as u64).unwrap();
            assert_eq!(super::super::word(record, 0), cookie);
            assert_eq!(super::super::word(record, 32), i as u64 + 1);
        }
        assert_eq!(c.ack(1, 4), Ok(Reply(0, 4, 4)));
    }

    #[test]
    fn retiring_stops_both_queues_and_reopen_requires_fresh_authorization() {
        let mut sender = UserRole::Sender.space().unwrap();
        let mut replies = 0;
        let mut pair = Pair::application(&mut sender, &mut replies, 1, 0, 1).unwrap();
        pair.bind_data().unwrap();
        assert_eq!(
            pair.channel.submit(1, 0, 4, 0, |i| send(
                if i % 2 == 0 {
                    SEND_HANDLE
                } else {
                    DATA_SEND_HANDLE
                },
                1 + i as u64
            )),
            Reply(0, 4, 4)
        );
        assert_eq!(pair.next_receiver(false), Some(RECEIVE_HANDLE));
        assert_eq!(pair.next_receiver(true), Some(DATA_RECEIVE_HANDLE));
        let r = Receiver {
            space: &pair.receiver,
            h: DATA_RECEIVE_HANDLE,
            principal: 3,
            instance: pair.calls.generation,
        };
        pair.channel.take(r, 1, 0, &mut [0; 1024]).unwrap();
        pair.retire_application().unwrap();
        assert!(pair.channel.drained());
        assert_eq!(pair.cursors().2, 4);
        assert_eq!(pair.runnable(UserRole::Sender), Err(STALE));
        assert_eq!(pair.runnable(UserRole::Receiver), Err(STALE));
        assert_eq!(pair.bind_data(), Err(DENIED));
        let mut next = pair.reopen(2).unwrap();
        assert_eq!(next.next_receiver(false), None);
        assert_eq!(
            next.channel
                .submit(2, 0, 1, 0, |_| send(DATA_SEND_HANDLE, 1)),
            Reply(crate::invoke::BAD_HANDLE, 0, 0)
        );
        next.bind_data().unwrap();
        assert_eq!(
            next.channel
                .submit(1, 0, 1, 0, |_| send(DATA_SEND_HANDLE, 1)),
            Reply::error(STALE)
        );
        assert_eq!(
            next.channel
                .submit(2, 0, 1, 0, |_| send(DATA_SEND_HANDLE, 1)),
            Reply(0, 1, 1)
        );
        let r = Receiver {
            space: &next.receiver,
            h: DATA_RECEIVE_HANDLE,
            principal: 3,
            instance: next.calls.generation,
        };
        next.channel.take(r, 1, 0, &mut [0; 1024]).unwrap();
        assert_eq!(next.channel.reply(r, 2, 0, 0, 0, None), Err(STALE));
        next.channel.reply(r, 5, 0, 0, 0, None).unwrap();
    }
    #[test]
    fn application_endpoints_are_private_and_rebinding_keeps_authority() {
        let mut a = UserRole::Sender.space().unwrap();
        let mut b = UserRole::Sender.space().unwrap();
        let (mut ar, mut br) = (19, 23);
        for slot in [0, 65] {
            assert!(matches!(
                Pair::application(&mut a, &mut ar, slot, 0, 1),
                Err(INVALID)
            ));
        }
        let first = Pair::application(&mut a, &mut ar, 1, 0, 4).unwrap();
        let second = Pair::application(&mut b, &mut br, 64, 0, 4).unwrap();
        let oid = first.channel.oid;
        assert_ne!(oid, second.channel.oid);
        assert_ne!(oid, ENDPOINT);
        assert_eq!(first.receiver.lookup(RECEIVE_HANDLE).unwrap().oid, oid);
        assert_eq!(first.channel.sender.lookup(SEND_HANDLE).unwrap().oid, oid);
        assert_eq!(
            first.channel.sender.lookup(TAGGED_SEND_HANDLE).unwrap().oid,
            oid
        );
        assert!(super::super::access(&second.receiver, RECEIVE_HANDLE, 6, oid, RECV).is_err());
        let first = first.reopen(5).unwrap();
        assert_eq!(first.channel.oid, oid);
        assert_eq!(*first.channel.replies, 19);
        assert!(matches!(first.reopen(5), Err(STALE)));
        assert!(matches!(second.reopen(3), Err(STALE)));
    }

    #[test]
    fn fork_preserves_current_window_epoch_but_never_unsettled_work() {
        let mut sender = UserRole::Sender.space().unwrap();
        let mut replies = 41;
        let mut endpoint = Pair::child(&mut sender, &mut replies, 183, 26).unwrap();
        assert_eq!(endpoint.cursors(), (183, 183, 183, 1));
        assert_eq!(endpoint.channel.ack(1, 183), Err(STALE));
        assert_eq!(endpoint.channel.ack(26, 183), Ok(Reply(0, 183, 183)));
        let mut renewed = endpoint.reopen(27).unwrap();
        assert_eq!(renewed.cursors(), (0, 0, 0, 1));
        assert_eq!(renewed.channel.ack(26, 0), Err(STALE));
        assert_eq!(renewed.channel.ack(27, 0), Ok(Reply(0, 0, 0)));
        assert_eq!(*renewed.channel.replies, 41);
    }

    #[test]
    fn invalid_inherited_cursor_or_epoch_is_rejected_before_grant_install() {
        let mut sender = UserRole::Sender.space().unwrap();
        let mut replies = 0;
        assert!(matches!(
            Pair::child(&mut sender, &mut replies, 1, 0),
            Err(INVALID)
        ));
        assert!(matches!(
            Pair::child(&mut sender, &mut replies, u64::MAX, 1),
            Err(INVALID)
        ));
        assert!(Pair::new(&mut sender, &mut replies).is_ok());
    }
}
