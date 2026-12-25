//! One same-CPU rendezvous slot. The scheduler holds the registration token
//! across sleep and supplies the current receiver context again at commit.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Flight {
    cookie: u64,
    lease: u64,
    id: u64,
    principal: u64,
    instance: u64,
    pub(super) cancel: bool,
    pending: bool,
    result: Option<Reply>,
}

#[derive(Clone, Copy)]
pub(super) struct Registration {
    token: Accept,
    head: u64,
    deadline: u64,
    cpu: u64,
    principal: u64,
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
        if self.first.is_some() || deadline == 0 {
            return Err(AGAIN);
        }
        if expired(deadline, now) {
            return Err(TIMEOUT);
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
        let v = access(self.sender, h, 6, self.oid, SEND)?;
        let [op, a, b, cookie] = args;
        if op > u32::MAX as u64 {
            return Err(RANGE);
        }
        if cookie == 0 {
            return Err(INVALID);
        }
        if self.short.is_some() {
            return Err(BUSY);
        }
        if self.closed {
            return Err(CLOSED);
        }
        let w = self.accepting.ok_or(AGAIN)?;
        if token != w.token
            || w.cpu != cpu
            || w.head != self.head
            || expired(w.deadline, now)
            || (r.principal, r.instance, r.h) != (w.principal, w.instance, w.h)
            || self.authorize(r, RECV).is_err()
        {
            return Err(AGAIN);
        }
        if u64::MAX - self.completion.seq <= self.head - self.tail {
            return Err(EXHAUSTED);
        }
        let id = self.replies.checked_add(1).ok_or(EXHAUSTED)?;
        let lease = self.sender.admit(h, SEND)?;
        *self.replies = id;
        self.accepting = None;
        self.short = Some(Flight {
            cookie,
            lease,
            id,
            principal: r.principal,
            instance: r.instance,
            cancel: false,
            pending: false,
            result: None,
        });
        Ok([0, v.tag, id, op, a, b])
    }

    pub(super) fn short_active(&self) -> bool {
        self.short.is_some_and(|f| f.result.is_none())
    }

    pub(super) fn short_by_id<const D: usize>(
        &self,
        r: Receiver<D>,
        id: u64,
    ) -> Result<Option<Flight>, i64> {
        let Some(f) = self.short.filter(|f| f.id == id && f.result.is_none()) else {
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

    pub(super) fn finish_short(&mut self, result: Reply) {
        let f = self.short.as_mut().unwrap();
        self.sender.complete(f.lease).expect("live Short lease");
        f.result = Some(result);
        if f.pending {
            self.completion.publish(1)
        }
    }

    pub fn resume_short(&mut self) -> Result<Reply, i64> {
        let f = self.short.as_mut().filter(|f| !f.pending).ok_or(STALE)?;
        if let Some(result) = f.result {
            self.short = None;
            return Ok(result);
        }
        f.pending = true;
        Ok(Reply(-16, f.cookie, 1))
    }

    pub fn cancel_short(&mut self, epoch: u64, cookie: u64) -> Result<(), i64> {
        if epoch != self.epoch {
            return Err(STALE);
        }
        let f = self
            .short
            .as_mut()
            .filter(|f| f.cookie == cookie && f.result.is_none())
            .ok_or(STALE)?;
        f.cancel = true;
        Ok(())
    }

    pub fn collect_short(&mut self, epoch: u64, cookie: u64) -> Result<Reply, i64> {
        if epoch != self.epoch {
            return Err(STALE);
        }
        let f = self
            .short
            .filter(|f| f.cookie == cookie && f.pending)
            .ok_or(STALE)?;
        let result = f.result.ok_or(AGAIN)?;
        self.short = None;
        Ok(result)
    }
}
