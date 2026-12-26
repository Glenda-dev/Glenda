//! Single-thread managed Native client under the same boot authority and
//! 0520 validation as a module. It receives no module or lifecycle rights.
use super::*;
use crate::{
    invoke::{INVOKE, Reply, Request},
    ipc::{Channel, Receiver},
};

pub struct Native {
    module: UserModule,
    order: u8,
    replies: u64,
    exited: bool,
}
pub struct Session<'a> {
    t: &'a mut Thread,
    channel: Channel<'a, 8, 32>,
    receiver: Receiver<'a, 8>,
    mask: usize,
    exited: &'a mut bool,
}
#[derive(Clone, Copy)]
pub struct Answer {
    pub business: u64,
    pub value: u64,
    pub len: usize,
    pub body: [u8; 64],
}
impl Answer {
    pub fn value(v: u64) -> Self {
        Self {
            business: 0,
            value: v,
            len: 0,
            body: [0; 64],
        }
    }
    pub fn error(code: i64) -> Self {
        Self {
            business: code as u64,
            ..Self::value(0)
        }
    }
    pub fn words(data: &[u64]) -> Result<Self> {
        if data.len() > 8 {
            return Err(RANGE);
        }
        let mut a = Self::value(0);
        write(&mut a.body, data);
        a.len = data.len() * 8;
        Ok(a)
    }
    fn publish<const C: usize, const D: usize>(
        &self,
        chan: &mut Channel<8, C>,
        r: Receiver<D>,
        id: u64,
    ) -> Result<()> {
        if self.len > 64 || (self.business != 0 && (self.len != 0 || self.value != 0)) {
            return Err(INVALID);
        }
        let n = self.len as u64;
        let mut ctl = [0; 1024];
        write(
            &mut ctl,
            &[0x1_31434947, 0x602 | ((32 + n) << 32) | (n << 48)],
        );
        ctl[32..32 + self.len].copy_from_slice(&self.body[..self.len]);
        chan.reply(r, id, self.business, self.value, n, Some(&ctl))
    }
}
impl Native {
    pub fn register(
        space: &mut Space<256>,
        boot: &BootInfo<'_>,
        layout: Layout,
        rx: &mut [u8],
        gna: &mut [u8],
    ) -> Result<Self> {
        let mut module = UserModule::register_kind(space, boot, layout, rx, gna, true)?;
        let t = &mut module.thread;
        t.verify(space)?;
        require(&module.manager, 1, 5, RUN)?;
        t.state = State::Ready;
        Ok(Self {
            module,
            order: rx[12],
            replies: 0,
            exited: false,
        })
    }
    pub fn principal(&self) -> u64 {
        self.module.thread.principal
    }
    pub fn serve<R>(&mut self, f: impl FnOnce(&mut Session<'_>) -> Result<R>) -> Result<R> {
        let t = &mut self.module.thread;
        if self.exited || t.pending || t.state != State::Ready {
            return Err(BUSY);
        }
        let manager = &self.module.manager;
        let r = Receiver {
            space: manager,
            h: 7,
            principal: require(manager, 7, 6, RECV)?.oid,
            instance: manager.identity(),
        };
        let notify = require(&t.local, LOCAL[3], 7, WAIT)?.oid;
        t.pending = true;
        let mut local = core::mem::replace(&mut t.local, Space::new(1));
        let result = (|| {
            let channel = Channel::new(
                &mut local,
                t.principal,
                r.principal,
                1,
                &mut self.replies,
                1,
                notify,
            )?;
            f(&mut Session {
                t,
                channel,
                receiver: r,
                mask: (1 << self.order) - 1,
                exited: &mut self.exited,
            })
        })();
        t.local = local;
        if !self.exited || result.is_err() {
            t.state = State::Isolated;
            return result.and(Err(BUSY));
        }
        t.pending = false;
        result
    }
    /// After the private root has been invalidated.
    pub fn retire(self, space: &mut Space<256>) -> Result<()> {
        let t = self.module.thread;
        t.verify(space)?;
        if t.pending || !self.exited || t.state != State::Stopped {
            return Err(BUSY);
        }
        space.complete(t.ram.2)
    }
}
impl Session<'_> {
    pub fn run(&mut self, s: &Space<256>, root: u64, d: u64) -> Result<Initial> {
        let sender = self.channel.sender_authority();
        if require(sender, LOCAL[2], 3, Q)?.oid != require(self.receiver.space, 3, 3, Q)?.oid {
            return Err(DENIED);
        }
        self.t.run_authorized(s, root, d)
    }
    pub fn save(&mut self, d: u64, pc: u64, sp: u64) -> Result<()> {
        self.t.save(d, pc, sp)
    }
    pub fn invoke(
        &mut self,
        q: Request,
        tx: &[u8],
        rx: &mut [u8],
        dispatch: impl FnOnce(u64, u32, &[u8]) -> Result<Answer>,
    ) -> Result<Option<Reply>> {
        if q.number != INVOKE
            || q.handle != LOCAL[0]
            || self.t.state != State::Ready
            || *self.exited
        {
            return Err(DENIED);
        }
        let (head, ack, tail, _) = self.channel.cursors();
        let [epoch, seq, count, last] = q.args;
        if last != 0 || tx.len() != rx.len() || rx.len() < 2048 + 128 * (self.mask + 1) {
            return Err(INVALID);
        }
        let reply = match q.method {
            0x510 if head == seq && head == tail && tail == ack && count == 1 => {
                let i = 2048 + 128 * (seq as usize & self.mask);
                core::sync::atomic::fence(Ordering::Acquire);
                let sq: [u8; 128] = tx[i..i + 128].try_into().unwrap();
                if word(&sq, 0) != PROXY {
                    return Err(DENIED);
                }
                let submitted = self.channel.submit(epoch, seq, 1, 0, |_| sq);
                if submitted.0 != 0 {
                    return Ok(Some(submitted));
                }
                let mut ctl = [0; 1024];
                self.channel.take(self.receiver, 1, 0, &mut ctl)?;
                let n = word(&ctl, 9) as usize;
                if n > 64 || word(&ctl, 7) != self.t.principal || word(&ctl, 10) != 1 {
                    return Err(DENIED);
                }
                let a = dispatch(word(&ctl, 7), word(&ctl, 8) as u32, &ctl[96..96 + n])?;
                a.publish(&mut self.channel, self.receiver, word(&ctl, 4))?;
                rx[i..i + 128].copy_from_slice(self.channel.completion(seq).ok_or(STALE)?);
                submitted
            }
            0x511 if count == 0 && seq == tail && tail > ack => self.channel.ack(epoch, seq)?,
            0x526 if q.args == [0; 4] && head == tail && tail == ack && head > 0 => {
                self.channel.begin_shutdown(self.receiver)?;
                if !self.channel.drained() {
                    return Err(BUSY);
                }
                *self.exited = true;
                self.t.state = State::Stopped;
                return Ok(None);
            }
            _ => return Err(INVALID),
        };
        let (head, ack, tail, event) = self.channel.cursors();
        core::sync::atomic::fence(Ordering::Release);
        write(&mut rx[64..], &[head, ack]);
        write(&mut rx[128..], &[tail]);
        write(&mut rx[192..], &[event]);
        Ok(Some(reply))
    }
}

use crate::cspace::give::{Installed, Target};
/// A receiver is always resolved from a parked carrier with live GMS1 exports.
pub struct Port<'a>(Receiver<'a, 32>);
impl<'a> Port<'a> {
    fn resolve(s: &'a Space<32>, e: &Exports, p: u64, terminal: bool) -> Result<Self> {
        e.grants(s)?;
        let (h, _) = e.roots[if terminal { 1 } else { 3 }];
        Ok(Self(Receiver {
            space: s,
            h,
            principal: p,
            instance: e.owner,
        }))
    }
    pub fn user(m: &'a UserModule, terminal: bool) -> Result<Self> {
        let t = &m.thread;
        if t.state != State::Ready || t.pending {
            return Err(BUSY);
        }
        Self::resolve(
            &t.local,
            t.exports.as_ref().ok_or(STALE)?,
            t.principal,
            terminal,
        )
    }
    pub fn kernel(h: &'a mut Hosted, e: &Exports, terminal: bool) -> Result<Self> {
        let (p, _) = h.module_identity()?;
        Self::resolve(h.space_mut(), e, p, terminal)
    }
    fn oid(&self) -> Result<u64> {
        Ok(require(self.0.space, self.0.h, 6, RECV)?.oid)
    }
}
pub trait Service {
    fn port(&mut self, terminal: bool) -> Result<Port<'_>>;
    fn process(&mut self, owner: u64, tag: u64, op: u32, payload: &[u8]) -> Result<Answer>;
}
/// Only the managed proxy sees a destination handle. The issuance record
/// cannot be constructed from a Native message or a receiver-supplied H.
pub struct Proxy {
    target: Target<16>,
    issuer: Space<32>,
    owner: u64,
    principal: u64,
    notify: u64,
    replies: u64,
}
pub struct Client {
    grant: Installed,
    source: u64,
    tag: u64,
    oid: u64,
    terminal: bool,
}
impl Proxy {
    pub fn new(n: &Native) -> Result<Self> {
        let target = Target::create(1)?;
        let mut issuer = Space::new(1);
        issuer.install(1, target.id(), 4, CREATE, false)?;
        let principal = require(&n.module.manager, 7, 6, RECV)?.oid;
        let notify = require(&n.module.manager, 4, 7, SIGNAL)?.oid;
        Ok(Self {
            target,
            issuer,
            owner: n.principal(),
            principal,
            notify,
            replies: 0,
        })
    }
    pub fn install(&mut self, p: Port<'_>, tag: u64, terminal: bool) -> Result<Client> {
        let oid = p.oid()?;
        if tag == 0 {
            return Err(INVALID);
        }
        let source = self.issuer.free_handle()?;
        self.issuer
            .install(source, oid, 6, SEND | 4 | 8 | CTL, false)?;
        let q = Request {
            number: INVOKE,
            handle: 1,
            method: 0x403,
            args: [source, SEND, tag, 0],
        };
        let grant = match self.target.give(&mut self.issuer, q) {
            Ok(g) => g,
            Err(e) => {
                self.issuer.close(source)?;
                return Err(e);
            }
        };
        let (h, b) = grant.result();
        if h == 0 || b == 0 {
            return Err(STALE);
        }
        Ok(Client {
            grant,
            source,
            oid,
            tag,
            terminal,
        })
    }
    pub fn verify(&self, c: &Client, p: Port<'_>) -> Result<()> {
        if p.oid()? != c.oid {
            return Err(STALE);
        }
        self.target.validate(&self.issuer, c.grant)
    }
    pub fn revoke(&mut self, c: Client) -> Result<()> {
        let id = self.issuer.revoke(self.principal, c.source)?;
        self.issuer.progress(self.principal, id)?;
        self.issuer.finish(self.principal, id)?;
        self.target.withdraw(&mut self.issuer, c.grant)?;
        Ok(())
    }
    pub fn transact(
        &mut self,
        c: &Client,
        service: &mut impl Service,
        caller: u64,
        op: u32,
        body: &[u8],
    ) -> Result<Answer> {
        if caller != self.owner || body.len() > 56 || op == 0 {
            return Err(DENIED);
        }
        self.verify(c, service.port(c.terminal)?)?;
        self.target.send(&mut self.issuer, c.grant, |sender, h| {
            let mut channel = Channel::<8, 16>::new(
                sender,
                self.principal,
                c.oid,
                1,
                &mut self.replies,
                1,
                self.notify,
            )?;
            let mut sq = [0; 128];
            write(
                &mut sq,
                &[h, 1, 0, 0, 0, u64::from(op) | ((body.len() as u64) << 32)],
            );
            sq[64..64 + body.len()].copy_from_slice(body);
            let Reply(0, 1, 1) = channel.submit(1, 0, 1, 0, |_| sq) else {
                return Err(BUSY);
            };
            let mut ctl = [0; 1024];
            channel.take(service.port(c.terminal)?.0, 1, 0, &mut ctl)?;
            let id = word(&ctl, 4);
            if word(&ctl, 5) != c.tag
                || word(&ctl, 7) != self.principal
                || word(&ctl, 8) != op as u64
                || word(&ctl, 9) != body.len() as u64
                || word(&ctl, 10) != 1
            {
                return Err(DENIED);
            }
            let a = service.process(self.owner, c.tag, op, &ctl[96..96 + body.len()])?;
            a.publish(&mut channel, service.port(c.terminal)?.0, id)?;
            let cq = channel.completion(0).ok_or(STALE)?;
            if word(cq, 0) != 1 || word(cq, 1) != 0 || word(cq, 4) != 1 || word(cq, 6) != 1 {
                return Err(STALE);
            }
            let out = Answer {
                business: word(cq, 2),
                value: word(cq, 3),
                len: word(cq, 5) as usize,
                body: cq[64..].try_into().unwrap(),
            };
            channel.ack(1, 1)?;
            // The shared destination stays open after the one-shot sender retires.
            let (head,ack,tail,_) = channel.cursors();
            if (head,ack,tail)!=(1,1,1) {
                return Err(BUSY);
            }
            Ok(out)
        })
    }
}
