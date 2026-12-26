//! Send one request on the instance's private Lifecycle endpoint. The
//! supervisor owns the SQ and CQ, the receiver only sees RX.Control. Keep
//! the reply authority live while another address space runs at EL0.
use super::*;
use crate::ipc::{Channel, Receiver};

pub(super) struct Commands {
    principal: u64,
    replies: u64,
    identity: [u64; 2],
    operation: u64,
    phase: u64,
    result: Option<(u64, u64)>,
}
impl Commands {
    pub(super) fn new(principal: u64) -> Self {
        Self {
            principal,
            replies: 0,
            identity: [0; 2],
            operation: 0,
            phase: 0,
            result: None,
        }
    }
    pub(super) fn drained(&self) -> bool {
        self.phase == 0 || self.finished()
    }
    pub(super) fn finished(&self) -> bool {
        self.phase == 5
    }
    fn check(&self, method: u64, [id, generation, operation]: [u64; 3]) -> Result<()> {
        if id == 0 || generation == 0 || !(1..=5).contains(&method) {
            return Err(INVALID);
        }
        if operation != self.operation.checked_add(1).ok_or(EXHAUSTED)?
            || self.operation > 0 && self.identity != [id, generation]
        {
            return Err(STALE);
        }
        if method != self.phase + 1 {
            return Err(BUSY);
        }
        Ok(())
    }
}

fn receiver(t: &Thread) -> Receiver<'_, 32> {
    Receiver {
        space: &t.local,
        h: PRIVATE,
        principal: t.principal,
        instance: t.local.identity(),
    }
}

/// A linear, one-call loan. Dropping an unresolved call isolates the
/// carrier, even after the reply slot has been released as UNKNOWN.
#[must_use]
pub struct Flight<'a> {
    t: &'a mut Thread,
    channel: Channel<'a, 8, 8>,
    method: u64,
    id: u64,
    epoch: u64,
    phase: &'a mut u64,
    result: &'a mut Option<(u64, u64)>,
    ran: bool,
}
impl UserModule {
    /// Look up the preceding outcome without running its hook again.
    pub fn outcome(&self, method: u64, args: [u64; 3]) -> Result<u64> {
        let c = &self.commands;
        if c.identity != [args[0], args[1]] || c.operation != args[2] {
            return Err(STALE);
        }
        match c.result {
            Some((m, code)) if m == method => Ok(code),
            Some(_) => Err(STALE),
            None => Err(BUSY),
        }
    }

    pub fn begin(&mut self, method: u64, args: [u64; 3], rx: &mut [u8]) -> Result<Flight<'_>> {
        self.grants()?;
        let t = &mut self.thread;
        if t.pending || t.state != State::Ready {
            return Err(BUSY);
        }
        if rx.len() < 2048
            || word(rx, 2) != rx.len() as u64
            || word(rx, 6) != t.initial.2[3]
            || word(rx, 39) != t.principal
        {
            return Err(INVALID);
        }
        let cmd = &mut self.commands;
        cmd.check(method, args)?;
        let endpoint = require(&t.local, PRIVATE, 6, RECV)?.oid;
        let notify = require(&self.manager, 4, 7, SIGNAL)?.oid;
        let epoch = args[2];
        let mut q = Channel::<8, 8>::new(
            &mut self.manager,
            cmd.principal,
            endpoint,
            epoch,
            &mut cmd.replies,
            1,
            notify,
        )?;
        let mut sq = [0; 128];
        write(&mut sq, &[MANAGE, epoch]);
        write(&mut sq[40..], &[method | 24 << 32]);
        write(&mut sq[64..], &args);
        let r = q.submit(epoch, 0, 1, 0, |_| sq);
        if r.0 != 0 {
            return Err(r.0);
        }
        let control: &mut Control = (&mut rx[1024..2048]).try_into().map_err(|_| INVALID)?;
        t.pending = true;
        q.take(receiver(t), 1, 0, control)?;
        cmd.identity = [args[0], args[1]];
        cmd.operation = epoch;
        cmd.result = None;
        Ok(Flight {
            t,
            channel: q,
            method,
            id: word(control, 4),
            epoch,
            phase: &mut cmd.phase,
            result: &mut cmd.result,
            ran: false,
        })
    }
}
impl Flight<'_> {
    pub fn run(&mut self, space: &Space<256>, root: u64, decision: u64) -> Result<Initial> {
        let image = self.t.run(space, root, decision)?;
        self.ran = true;
        Ok(image)
    }
    pub fn save(&mut self, decision: u64, pc: u64, sp: u64) -> Result<()> {
        self.t.save(decision, pc, sp)
    }
    pub fn complete(mut self, id: u64, business: u64) -> Result<()> {
        if self.t.state != State::Ready || !self.ran {
            return Err(BUSY);
        }
        if business > 8 {
            return Err(BAD_ABI);
        }
        self.channel
            .reply(receiver(self.t), id, business, 0, 0, None)?;
        let cq = self.channel.completion(0).ok_or(STALE)?;
        if word(cq, 0) != self.epoch
            || word(cq, 1) != 0
            || word(cq, 2) != business
            || word(cq, 3) != 0
            || word(cq, 5) != 0
            || word(cq, 6) != self.epoch
        {
            return Err(BAD_ABI);
        }
        self.channel.ack(self.epoch, 1)?;
        if business == 0 {
            *self.phase = self.method;
        }
        *self.result = Some((self.method, business));
        self.t.pending = false;
        Ok(())
    }
}
impl Drop for Flight<'_> {
    fn drop(&mut self) {
        if self.t.pending {
            if self.channel.abort(receiver(self.t), self.id, 2).is_ok() {
                let _ = self.channel.ack(self.epoch, 1);
            }
            self.t.state = State::Isolated;
        }
    }
}
