//! The private Workers import uses a separate SEND branch and a real
//! endpoint on the reserved execution carrier. No receiver stack or
//! management capability crosses the IPC boundary.
use super::*;
use crate::ipc::{Channel, Receiver};

pub trait WorkerReceiver {
    fn carrier(&mut self) -> &mut Resident;
    fn execute(&mut self, words: &mut [u64; 32]) -> Result<u64>;
}
pub struct WorkerLink {
    receiver: (u64, View),
    owner: u64,
    sender: Option<(u64, View)>,
    caller: u64,
    principal: u64,
    session: u64,
    notify: u64,
    serial: u64,
    replies: u64,
    closed: bool,
    unresolved: bool,
}
impl WorkerLink {
    /// Called before GMS1 publication. Execution also declares the
    /// optional resident interface, so Workers is export index 1.
    pub fn install(space: &mut Space<32>) -> Result<Self> {
        if space.partition() != 1 || space.lookup(ADMIN).is_ok() {
            return Err(DENIED);
        }
        let owner = space.ensure_instance()?;
        let session = fresh()?;
        let h = session + 13;
        space.install(h, session + 1, 6, RECV, false)?;
        Ok(Self {
            owner,
            receiver: (h, space.lookup(h)?),
            session,
            principal: 0,
            caller: 0,
            notify: 0,
            sender: None,
            serial: 0,
            replies: 0,
            closed: false,
            unresolved: false,
        })
    }
    pub fn grants(&self, space: &Space<32>) -> Result<[Grant; 1]> {
        let (h, v) = self.receiver;
        if space.identity() != self.owner || space.lookup(h)? != v {
            return Err(STALE);
        }
        Ok([(3, 1, h, RECV, v.branch)])
    }

    pub fn bind_user(&mut self, m: &mut UserModule) -> Result<Grant> {
        let t = &mut m.thread;
        if t.state != State::Stopped || t.pending {
            return Err(BUSY);
        }
        t.exports.as_ref().ok_or(STALE)?.grants(&t.local)?;
        self.bind(&mut t.local, t.principal, LOCAL[3])
    }
    pub fn bind_kernel(&mut self, m: &mut Hosted, e: &Exports) -> Result<Grant> {
        let (principal, notify) = m.module_identity()?;
        e.grants(m.space_mut())?;
        self.bind(m.space_mut(), principal, notify)
    }
    fn bind(&mut self, s: &mut Space<32>, principal: u64, notify: u64) -> Result<Grant> {
        if self.sender.is_some() || s.identity() == self.owner || principal == 0 {
            return Err(DENIED);
        }
        let notify = require(s, notify, 7, WAIT)?;
        let h = s.free_handle()?;
        s.install(h, self.receiver.1.oid, 6, SEND, false)?;
        let v = s.lookup(h)?;
        self.sender = Some((h, v));
        self.caller = s.identity();
        self.principal = principal;
        self.notify = notify.oid;
        Ok((2, 1, h, SEND, v.branch))
    }
    pub fn call_user(
        &mut self,
        m: &mut UserModule,
        provider: &mut impl WorkerReceiver,
        method: u64,
        args: &[u64],
    ) -> Result<(u64, [u64; 4])> {
        let t = &mut m.thread;
        if !matches!(t.state, State::Ready | State::Stopped) || t.pending {
            return Err(BUSY);
        }
        self.send(&mut t.local, t.principal, provider, method, args)
    }
    pub fn call_kernel(
        &mut self,
        m: &mut Hosted,
        provider: &mut impl WorkerReceiver,
        method: u64,
        args: &[u64],
    ) -> Result<(u64, [u64; 4])> {
        let (principal, _) = m.module_identity()?;
        self.send(m.space_mut(), principal, provider, method, args)
    }
    fn send(
        &mut self,
        s: &mut Space<32>,
        principal: u64,
        service: &mut impl WorkerReceiver,
        method: u64,
        args: &[u64],
    ) -> Result<(u64, [u64; 4])> {
        const WIDTH: [usize; 14] = [3, 5, 5, 8, 7, 6, 7, 7, 6, 4, 6, 4, 2, 2];
        if self.closed || self.unresolved {
            return Err(BUSY);
        }
        if !(1..=14).contains(&method) || args.len() != WIDTH[method as usize - 1] {
            return Err(INVALID);
        }
        let p = service.carrier().mailbox_owner();
        let (h, v) = self.sender.ok_or(DENIED)?;
        if s.identity() != self.caller || s.lookup(h)? != v || principal != self.principal {
            return Err(DENIED);
        }
        self.grants(p.space_mut())?;
        let (provider, _) = p.module_identity()?;
        fn rec(space: &Space<32>, h: u64, principal: u64, instance: u64) -> Receiver<'_, 32> {
            Receiver {
                space,
                h,
                principal,
                instance,
            }
        }
        let seq = self.serial.checked_add(1).ok_or(EXHAUSTED)?;
        let mut channel =
            Channel::<8, 32>::new(s, principal, v.oid, seq, &mut self.replies, 1, self.notify)?;
        let mut sq = [0; 128];
        write(&mut sq, &[h, seq]);
        write(&mut sq[40..], &[method | ((args.len() as u64 * 8) << 32)]);
        write(&mut sq[64..], args);
        let r = channel.submit(seq, 0, 1, 0, |_| sq);
        if r.0 != 0 {
            return Err(r.0);
        }
        self.unresolved = true;
        self.serial = seq;
        let mut ctl = [0; 1024];
        channel.take(
            rec(p.space_mut(), self.receiver.0, provider, self.owner),
            1,
            0,
            &mut ctl,
        )?;
        let id = word(&ctl, 4);
        let mut w = [0; 32];
        w[0] = word(&ctl, 8);
        w[1] = word(&ctl, 7);
        w[2] = self.session;
        w[3] = 8 * args.len() as u64;
        for i in 0..args.len() {
            w[4 + i] = word(&ctl, 12 + i)
        }
        let outcome = service.execute(&mut w);
        let p = service.carrier().mailbox_owner();
        let code = match outcome {
            Ok(code) if code <= 4 => code,
            _ => {
                channel.abort(
                    rec(p.space_mut(), self.receiver.0, provider, self.owner),
                    id,
                    2,
                )?;
                channel.ack(seq, 1)?;
                return Err(outcome.err().unwrap_or(BAD_ABI));
            }
        };
        let n = if code == 0 { 32 } else { 0 };
        let mut payload = None;
        if n != 0 {
            ctl.fill(0);
            write(
                &mut ctl,
                &[0x1_31434947, 0x602 | ((32 + n) << 32) | (n << 48)],
            );
            write(&mut ctl[32..], &w[12..16]);
            payload = Some(&ctl);
        }
        channel.reply(
            rec(p.space_mut(), self.receiver.0, provider, self.owner),
            id,
            code,
            0,
            n,
            payload,
        )?;
        let cq = channel.completion(0).ok_or(STALE)?;
        if word(cq, 0) != seq
            || word(cq, 1) != 0
            || word(cq, 2) != code
            || word(cq, 3) != 0
            || word(cq, 5) != n
            || word(cq, 6) != seq
        {
            return Err(BAD_ABI);
        }
        let values = core::array::from_fn(|i| word(cq, 8 + i));
        channel.ack(seq, 1)?;
        self.unresolved = false;
        self.closed = method == 14 && code == 0;
        Ok((code, values))
    }

    pub fn release_user(
        self,
        m: &mut UserModule,
        receiver: &mut impl WorkerReceiver,
    ) -> Result<()> {
        if m.thread.pending || !matches!(m.thread.state, State::Ready | State::Stopped) {
            return Err(BUSY);
        }
        self.release(&mut m.thread.local, receiver)
    }
    pub fn release_kernel(self, m: &mut Hosted, receiver: &mut impl WorkerReceiver) -> Result<()> {
        m.module_identity()?;
        self.release(m.space_mut(), receiver)
    }
    fn release(self, s: &mut Space<32>, receiver: &mut impl WorkerReceiver) -> Result<()> {
        if self.unresolved || self.serial != 0 && !self.closed {
            return Err(BUSY);
        }
        let (h, v) = self.sender.ok_or(STALE)?;
        if s.identity() != self.caller || s.lookup(h)? != v {
            return Err(DENIED);
        }
        let p = receiver.carrier().mailbox_owner().space_mut();
        self.grants(p)?;
        s.close(h)?;
        p.close(self.receiver.0)
    }
}
