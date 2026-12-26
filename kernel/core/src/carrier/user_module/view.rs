//! The approved boot pair shares a single View endpoint. Code executes
//! only on its own carrier stack. Control records and reply rights stay
//! with the supervisor while the receiver enters the LLGo service.
use super::*;
use crate::ipc::{Channel, Receiver};

pub struct ViewLink {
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
impl ViewLink {
    /// Called before GMS1 publication. Partition also declares the
    /// optional resident interface, so View is export index 1.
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
    pub fn session(&self) -> u64 {
        self.session
    }
    pub fn principal(&self) -> u64 {
        self.principal
    }

    pub fn bind_user(&mut self, m: &mut UserModule) -> Result<()> {
        let t = &mut m.thread;
        if t.state != State::Stopped {
            return Err(BUSY);
        }
        self.bind(
            &mut t.local,
            t.principal,
            LOCAL[3],
            t.exports.as_mut().ok_or(STALE)?,
        )
    }
    pub fn bind_kernel(&mut self, m: &mut Hosted, e: &mut Exports) -> Result<()> {
        let (principal, notify) = m.module_identity()?;
        self.bind(m.space_mut(), principal, notify, e)
    }
    fn bind(
        &mut self,
        s: &mut Space<32>,
        principal: u64,
        notify: u64,
        e: &mut Exports,
    ) -> Result<()> {
        if self.sender.is_some() || s.identity() == self.owner || principal == 0 {
            return Err(DENIED);
        }
        e.grants(s)?;
        let notify = require(s, notify, 7, WAIT)?;
        let h = self.session + 12;
        s.install(h, self.receiver.1.oid, 6, SEND, false)?;
        if let Err(code) = s.close(e.roots[0].0) {
            s.close(h)?;
            return Err(code);
        }
        let entry = (h, s.lookup(h)?);
        e.roots[0] = entry;
        self.sender = Some(entry);
        self.caller = s.identity();
        self.principal = principal;
        self.notify = notify.oid;
        Ok(())
    }

    pub fn call_user(
        &mut self,
        m: &mut UserModule,
        p: &mut Hosted,
        method: u64,
        version: u64,
        after: u64,
        enter: impl FnOnce(&mut Hosted, &mut [u64; 32]) -> Result<u64>,
    ) -> Result<(u64, [u64; 8])> {
        let t = &mut m.thread;
        if !matches!(t.state, State::Ready | State::Stopped) || t.pending {
            return Err(BUSY);
        }
        self.send(&mut t.local, t.principal, p, method, version, after, enter)
    }
    pub fn call_kernel(
        &mut self,
        m: &mut Hosted,
        p: &mut Hosted,
        method: u64,
        version: u64,
        after: u64,
        enter: impl FnOnce(&mut Hosted, &mut [u64; 32]) -> Result<u64>,
    ) -> Result<(u64, [u64; 8])> {
        let (principal, _) = m.module_identity()?;
        self.send(m.space_mut(), principal, p, method, version, after, enter)
    }

    fn send(
        &mut self,
        s: &mut Space<32>,
        principal: u64,
        p: &mut Hosted,
        method: u64,
        version: u64,
        after: u64,
        enter: impl FnOnce(&mut Hosted, &mut [u64; 32]) -> Result<u64>,
    ) -> Result<(u64, [u64; 8])> {
        if self.closed || self.unresolved {
            return Err(BUSY);
        }
        if !(1..=3).contains(&method) || method != 2 && version | after != 0 {
            return Err(INVALID);
        }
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
        write(
            &mut sq[40..],
            &[method | if method == 2 { 16 << 32 } else { 0 }],
        );
        write(&mut sq[64..], &[version, after]);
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
        w[3] = word(&ctl, 12);
        w[4] = word(&ctl, 13);
        let outcome = enter(p, &mut w);
        let code = match outcome {
            Ok(code) if code <= 10 => code,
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
        let n = match (method, code) {
            (1, 0) => 32,
            (2, 0) => 64,
            _ => 0,
        };
        let mut payload = None;
        if n != 0 {
            ctl.fill(0);
            write(
                &mut ctl,
                &[0x1_31434947, 0x602 | ((32 + n) << 32) | (n << 48)],
            );
            write(&mut ctl[32..], &w[8..8 + n as usize / 8]);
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
        self.closed = method == 3 && code == 0;
        Ok((code, values))
    }

    pub fn retire(self, s: &mut Space<32>) -> Result<()> {
        if self.unresolved || self.serial != 0 && !self.closed {
            return Err(BUSY);
        }
        self.grants(s)?;
        s.close(self.receiver.0)
    }
}
