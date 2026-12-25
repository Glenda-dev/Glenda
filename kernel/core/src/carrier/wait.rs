//! One protected §0501 continuation. The scheduler serializes invocation,
//! release of the outstanding lease, deadlines and revocation with the
//! carrier and its original Space. No user supplied callback or wait ID.
use super::*;
use crate::invoke::{INVOKE, Reply, Request, TIMEOUT};

pub enum Progress {
    Immediate(Reply),
    Blocked(Wait),
}

pub struct Wait {
    running: Instance,
    owner: u64,
    space: u64,
    ticket: u64,
    deadline: u64,
    off_stack: bool,
    result: Option<Reply>,
}

fn inspect<const N: usize>(
    space: &mut Space<N>,
    owner: u64,
    ticket: u64,
    deadline: u64,
    now: u64,
) -> Result<Reply> {
    match space.progress(owner, ticket) {
        Ok(()) => Ok(Reply(0, 1, 0)),
        Err(AGAIN) if deadline != 0 && now >= deadline => Ok(Reply::error(TIMEOUT)),
        Err(e) => Err(e),
    }
}

impl Carrier {
    /// The caller has detached the protected, current service Space from
    /// the Host under its lock. Publish 4→5 in the same turn as the recheck.
    pub fn wait_progress<const N: usize>(
        &mut self,
        space: &mut Space<N>,
        req: Request,
        now: u64,
        host: &mut impl Host,
    ) -> Result<Progress> {
        self.execution(self.current, State::Running)?;
        let (oid, id) = self.owner.ok_or(DENIED)?;
        let [ticket, deadline, z0, z1] = req.args;
        if req.number != INVOKE || req.method != 0x501 || z0 | z1 != 0 {
            return Err(INVALID);
        }
        if req.handle != id.thread_h
            || require(space, id.thread_h, 5, WAIT)?.oid != self.current.oid
            || require(space, id.space_h, 4, Q)?.oid != oid
            || space.partition() != id.partition
        {
            return Err(DENIED);
        }
        match inspect(space, id.principal, ticket, deadline, now) {
            Ok(r) => return Ok(Progress::Immediate(r)),
            Err(AGAIN) if deadline != 0 => {}
            Err(e) => return Err(e),
        }
        self.current.seq.checked_add(6).ok_or(EXHAUSTED)?;
        let wait = Wait {
            running: self.current,
            owner: id.principal,
            space: space.ensure_instance()?,
            ticket,
            deadline,
            off_stack: false,
            result: None,
        };
        host.fence(self.current, None);
        self.current.seq += 1;
        self.state = State::Blocked;
        Ok(Progress::Blocked(wait))
    }
}

impl Wait {
    pub fn deadline(&self) -> u64 {
        self.deadline
    }
    pub fn ticket(&self) -> u64 {
        self.ticket
    }
    fn at(&self, n: u64) -> Instance {
        Instance {
            seq: self.running.seq + n,
            ..self.running
        }
    }
    fn identify<const N: usize>(&self, thread: &Carrier, space: &Space<N>) -> Result<()> {
        let (_, id) = thread.owner.ok_or(STALE)?;
        if id.principal != self.owner
            || space.identity() != self.space
            || require(space, id.thread_h, 5, WAIT)?.oid != self.running.oid
        {
            return Err(STALE);
        }
        Ok(())
    }
    pub fn quiesce(&mut self, thread: &mut Carrier, host: &mut impl Host) -> Result<()> {
        thread.execution(self.at(1), State::Blocked)?;
        if self.off_stack {
            return Err(STALE);
        }
        host.quiesce(self.running)?;
        thread.remaining = 0;
        self.off_stack = true;
        Ok(())
    }
    /// A delayed timer may only resolve the exact blocked generation.
    /// A failed ready publication retains the original outcome for retry.
    pub fn wake<const N: usize>(
        &mut self,
        thread: &mut Carrier,
        space: &mut Space<N>,
        epoch: Instance,
        now: u64,
        host: &mut impl Host,
    ) -> Result<Reply> {
        if epoch != self.at(1) {
            return Err(STALE);
        }
        thread.execution(epoch, State::Blocked)?;
        if !self.off_stack {
            return Err(AGAIN);
        }
        self.identify(thread, space)?;
        // A failed publication can be retried after the owner finished
        // the ticket. Revalidate its generation even for a saved result.
        let observed = inspect(space, self.owner, self.ticket, self.deadline, now)?;
        let reply = *self.result.get_or_insert(observed);
        let next = self.at(2);
        host.ready(next)?;
        thread.current = next;
        thread.state = State::Ready;
        Ok(reply)
    }
    /// Consume the result once after a new permit on the original stack.
    pub fn deliver<const N: usize>(
        self,
        thread: &Carrier,
        space: &mut Space<N>,
        ticket: u64,
    ) -> Result<Reply> {
        thread.execution(self.at(4), State::Running)?;
        self.identify(thread, space)?;
        if ticket != self.ticket {
            return Err(STALE);
        }
        let reply = self.result.ok_or(AGAIN)?;
        match space.progress(self.owner, ticket) {
            Ok(()) => Ok(reply),
            Err(AGAIN) if reply == Reply::error(TIMEOUT) => Ok(reply),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_beats_equal_deadline_and_timeout_does_not_consume() {
        let mut s = Space::<2>::new(1);
        s.install(1, 1, 5, WAIT | SIGNAL, true).unwrap();
        let pin = s.admit(1, SIGNAL).unwrap();
        let id = s.restrict(5, 1, WAIT).unwrap();
        assert_eq!(inspect(&mut s, 5, id, 0, 10), Err(AGAIN));
        assert_eq!(inspect(&mut s, 5, id, 10, 9), Err(AGAIN));
        assert_eq!(inspect(&mut s, 5, id, 10, 10), Ok(Reply::error(TIMEOUT)));
        assert_eq!(s.finish(5, id), Err(AGAIN));
        s.complete(pin).unwrap();
        assert_eq!(inspect(&mut s, 5, id, 10, 10), Ok(Reply(0, 1, 0)));
        s.finish(5, id).unwrap();
        assert_eq!(inspect(&mut s, 5, id, 10, 11), Err(STALE));
    }
}
