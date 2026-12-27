//! One same-CPU rendezvous slot. The scheduler holds the registration token
//! across sleep and supplies the current receiver context again at commit.
use super::*;

/// Short and Call share a physical slot. Their collection keys never alias.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Short(u64),
    Call(Caller),
}

#[derive(Clone, Copy)]
pub(super) struct Flight {
    pub(super) kind: Kind,
    lease: u64,
    pub(super) id: u64,
    pub(super) principal: u64,
    pub(super) instance: u64,
    pub(super) cancel: bool,
    pub(super) pending: bool,
    pub(super) abandoned: bool,
    pub(super) result: Option<Reply>,
}

#[derive(Clone, Copy)]
pub(super) struct Registration {
    token: Accept,
    head: u64,
    deadline: u64,
    cpu: u64,
    pub(super) principal: u64,
    instance: u64,
    h: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Accept(u64);

impl<const N: usize, const C: usize> Channel<'_, N, C> {
    pub fn accept<const D: usize>(
        &mut self,
        r: Receiver<D>,
        cpu: u64,
        deadline: u64,
        now: u64,
    ) -> Result<Accept, i64> {
        self.authorize(r, RECV)?;
        if self.closed {
            return Err(CLOSED);
        }
        if self.queues[0].first.is_some() || deadline == 0 {
            return Err(AGAIN);
        }
        if expired(deadline, now) {
            return Err(TIMEOUT);
        }
        if self.calls.waiting(r.principal) {
            return Err(BUSY);
        }
        if self.accepting.is_some() {
            return Err(NO_RESOURCE);
        }
        self.last_wait = self.last_wait.checked_add(1).ok_or(EXHAUSTED)?;
        let token = Accept(self.last_wait);
        self.accepting = Some(Registration {
            token,
            head: self.head,
            deadline,
            cpu,
            principal: r.principal,
            instance: r.instance,
            h: r.h,
        });
        Ok(token)
    }

    /// A changed SQ head records a competing arrival even if the ordinary
    /// request has already been taken or cancelled by the time we run.
    pub fn poll_accept(
        &mut self,
        token: Accept,
        now: u64,
        cancel: bool,
    ) -> Result<Option<i64>, i64> {
        let w = self.accepting.filter(|w| w.token == token).ok_or(STALE)?;
        let status = if self.closed {
            CLOSED
        } else if self.head != w.head {
            AGAIN
        } else if expired(w.deadline, now) {
            TIMEOUT
        } else if cancel {
            CANCELLED
        } else {
            return Ok(None);
        };
        self.accepting = None;
        Ok(Some(status))
    }

    /// The return value is the receiving thread's register image. The caller
    /// remains blocked until the scheduler executes resume_short.
    pub fn short<const D: usize>(
        &mut self,
        h: u64,
        args: [u64; 4],
        cpu: u64,
        now: u64,
        r: Receiver<D>,
        token: Accept,
    ) -> Result<[u64; 6], i64> {
        self.try_short(h, args, cpu, now, r, Some(token))
    }

    /// A missing or temporarily ineligible waiter is a miss only after the
    /// sender's authority, method and private slot have been checked.
    pub(super) fn try_short<const D: usize>(
        &mut self,
        h: u64,
        args: [u64; 4],
        cpu: u64,
        now: u64,
        r: Receiver<D>,
        token: Option<Accept>,
    ) -> Result<[u64; 6], i64> {
        let v = access(self.sender, h, 6, self.oid, SEND)?;
        let [op, a, b, cookie] = args;
        if op > u32::MAX as u64 {
            return Err(RANGE);
        }
        if cookie == 0 {
            return Err(INVALID);
        }
        if self.direct.is_some() {
            return Err(BUSY);
        }
        if self.closed {
            return Err(CLOSED);
        }
        let w = self.accepting.ok_or(AGAIN)?;
        if token != Some(w.token)
            || w.cpu != cpu
            || w.head != self.head
            || expired(w.deadline, now)
            || (r.principal, r.instance, r.h) != (w.principal, w.instance, w.h)
            || self.authorize(r, RECV).is_err()
        {
            return Err(AGAIN);
        }
        let id = self.reserve_direct(h, r, Kind::Short(cookie))?;
        self.accepting = None;
        Ok([0, v.tag, id, op, a, b])
    }

    /// Reserve a reply and completion signal before removing the waiter.
    /// The channel borrows a non-recycling sequence across window epochs.
    pub(super) fn reserve_direct<const D: usize>(
        &mut self,
        h: u64,
        r: Receiver<D>,
        kind: Kind,
    ) -> Result<u64, i64> {
        debug_assert!(self.direct.is_none());
        if u64::MAX - self.completion.seq <= self.head - self.tail
            || u64::MAX - self.event_seq <= self.head - self.tail
        {
            return Err(EXHAUSTED);
        }
        let id = self.replies.checked_add(1).ok_or(EXHAUSTED)?;
        let lease = self.sender.admit(h, SEND)?;
        *self.replies = id;
        self.direct = Some(Flight {
            kind,
            lease,
            id,
            principal: r.principal,
            instance: r.instance,
            cancel: false,
            pending: false,
            abandoned: false,
            result: None,
        });
        Ok(id)
    }

    pub(super) fn direct_active(&self) -> bool {
        self.direct.is_some_and(|f| f.result.is_none())
    }

    pub(super) fn direct_by_id<const D: usize>(
        &self,
        r: Receiver<D>,
        id: u64,
    ) -> Result<Option<Flight>, i64> {
        let Some(f) = self.direct.filter(|f| f.id == id && f.result.is_none()) else {
            return Ok(None);
        };
        if f.principal != r.principal {
            return Err(DENIED);
        }
        if f.instance != r.instance {
            return Err(STALE);
        }
        Ok(Some(f))
    }

    pub(super) fn finish_direct(&mut self, result: Reply) {
        let f = self.direct.as_mut().unwrap();
        self.sender.complete(f.lease).expect("live direct lease");
        if f.abandoned {
            self.direct = None;
            return;
        }
        f.result = Some(result);
        if f.pending {
            // The result is now readable independently of the ordinary CQ.
            // Advance both publication sequences, in that order (§8).
            self.event_seq += 1;
            self.completion.publish(1)
        }
    }

    pub fn resume_short(&mut self) -> Result<Reply, i64> {
        let f = self
            .direct
            .as_mut()
            .filter(|f| !f.pending && !f.abandoned)
            .ok_or(STALE)?;
        let Kind::Short(cookie) = f.kind else {
            return Err(STALE);
        };
        if let Some(result) = f.result {
            self.direct = None;
            return Ok(result);
        }
        f.pending = true;
        Ok(Reply(-16, cookie, 1))
    }

    pub fn cancel_short(&mut self, epoch: u64, cookie: u64) -> Result<(), i64> {
        if epoch != self.epoch {
            return Err(STALE);
        }
        let f = self
            .direct
            .as_mut()
            .filter(|f| {
                f.kind == Kind::Short(cookie) && f.pending && !f.abandoned && f.result.is_none()
            })
            .ok_or(STALE)?;
        f.cancel = true;
        Ok(())
    }

    pub fn collect_short(&mut self, epoch: u64, cookie: u64) -> Result<Reply, i64> {
        if epoch != self.epoch {
            return Err(STALE);
        }
        let f = self
            .direct
            .filter(|f| f.kind == Kind::Short(cookie) && f.pending && !f.abandoned)
            .ok_or(STALE)?;
        let result = f.result.ok_or(AGAIN)?;
        self.direct = None;
        Ok(result)
    }

    pub(super) fn collect_short_until(
        &mut self,
        epoch: u64,
        cookie: u64,
        deadline: u64,
        now: u64,
    ) -> Result<Option<Reply>, i64> {
        match self.collect_short(epoch, cookie) {
            Ok(r) => Ok(Some(r)),
            Err(AGAIN) if deadline != 0 => {
                if expired(deadline, now) {
                    Err(TIMEOUT)
                } else {
                    Ok(None)
                }
            }
            Err(code) => Err(code),
        }
    }

    /// Each Channel belongs to exactly one sending thread. A death must
    /// retain an admitted lease, but must never signal a replacement thread.
    pub(super) fn abandon_short(&mut self) -> Result<(), i64> {
        let f = self
            .direct
            .as_mut()
            .filter(|f| matches!(f.kind, Kind::Short(_)) && !f.abandoned)
            .ok_or(STALE)?;
        if f.result.is_some() {
            self.direct = None;
        } else {
            f.cancel = true;
            f.abandoned = true;
        }
        Ok(())
    }
}
