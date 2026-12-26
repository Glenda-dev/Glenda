mod async_local;
pub use async_local::Flight;
// Single-thread managed Native client under the same boot authority and
// 0520 validation as a module. It receives no module or lifecycle rights.
use super::*;
use crate::{
    invoke::{INVOKE, Reply, Request},
    ipc::{Channel, Receiver, parked::Parked},
};

pub struct Native {
    module: UserModule,
    order: u8,
    replies: u64,
    exited: bool,
    suspended: Option<Parked<32>>,
}
pub struct Session<'a> {
    t: &'a mut Thread,
    channel: Channel<'a, 8, 32>,
    receiver: Receiver<'a, 8>,
    mask: usize,
    blocked: Option<u64>,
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
            suspended: None,
        })
    }
    pub fn principal(&self) -> u64 {
        self.module.thread.principal
    }
    pub fn serve<R>(&mut self, f: impl FnOnce(&mut Session<'_>) -> Result<R>) -> Result<R> {
        self.drive(None, f)
    }
    pub fn waiting(&self) -> bool {
        self.suspended.is_some()
    }
    pub fn drive<R>(
        &mut self,
        completion: Option<(Answer, &mut [u8])>,
        f: impl FnOnce(&mut Session<'_>) -> Result<R>,
    ) -> Result<R> {
        if let Some((a, rx)) = &completion
            && (rx.len() < 2048 + (128 << self.order)
                || a.len > 64
                || (a.business != 0 && (a.len != 0 || a.value != 0)))
        {
            return Err(INVALID);
        }
        if completion.is_some() != self.waiting() {
            return Err(STALE);
        }
        let t = &mut self.module.thread;
        if self.exited || t.pending != self.suspended.is_some() || t.state != State::Ready {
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
            let mask = (1 << self.order) - 1;
            let channel = if let Some((a, rx)) = completion {
                let id = self.suspended.as_ref().ok_or(STALE)?.id();
                let mut ch = Parked::resume(&mut self.suspended, &mut local, &mut self.replies, r)?;
                let seq = ch.cursors().2;
                let i = 2048 + 128 * (seq as usize & mask);
                a.publish(&mut ch, r, id)?;
                rx.get_mut(i..i + 128)
                    .ok_or(INVALID)?
                    .copy_from_slice(ch.completion(seq).ok_or(STALE)?);
                let (head, ack, tail, event) = ch.cursors();
                core::sync::atomic::fence(Ordering::Release);
                write(&mut rx[64..], &[head, ack]);
                write(&mut rx[128..], &[tail]);
                write(&mut rx[192..], &[event]);
                ch
            } else {
                Channel::new(
                    &mut local,
                    t.principal,
                    r.principal,
                    1,
                    &mut self.replies,
                    1,
                    notify,
                )?
            };
            let mut session = Session {
                blocked: None,
                t,
                channel,
                receiver: r,
                mask: (1 << self.order) - 1,
                exited: &mut self.exited,
            };
            let result = f(&mut session)?;
            if let Some(id) = session.blocked {
                self.suspended = Some(session.channel.park(PROXY, r, id)?);
            }
            Ok(result)
        })();
        t.local = local;
        if self.suspended.is_some() && result.is_ok() {
            return result;
        }
        if !self.exited || result.is_err() {
            t.state = State::Isolated;
            return result.and(Err(BUSY));
        }
        t.pending = false;
        result
    }
    /// A transport or peer loss retires the outer SEND and permanently
    /// seals the application. No CQ or success is invented for lost work.
    pub fn disconnect(&mut self) -> Result<()> {
        let t = &mut self.module.thread;
        Parked::retire(&mut self.suspended, &mut t.local)?;
        t.state = State::Stopped;
        t.pending = false;
        self.exited = true;
        Ok(())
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
        if self.blocked.is_some() {
            return Err(BUSY);
        }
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
        self.submit(q, tx, rx, |who, op, b| dispatch(who, op, b).map(Some))
    }
    pub fn blocked(&self) -> bool {
        self.blocked.is_some()
    }
    pub fn submit(
        &mut self,
        q: Request,
        tx: &[u8],
        rx: &mut [u8],
        dispatch: impl FnOnce(u64, u32, &[u8]) -> Result<Option<Answer>>,
    ) -> Result<Option<Reply>> {
        if self.blocked.is_some()
            || q.number != INVOKE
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
                let outcome = dispatch(word(&ctl, 7), word(&ctl, 8) as u32, &ctl[96..96 + n]);
                let a = match outcome {
                    Ok(Some(a)) => a,
                    Ok(None) => {
                        self.blocked = Some(word(&ctl, 4));
                        return Ok(Some(submitted));
                    }
                    Err(e) => {
                        self.channel.abort(self.receiver, word(&ctl, 4), 2)?;
                        return Err(e);
                    }
                };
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
    fn resolve(s: &'a Space<32>, e: &Exports, p: u64, index: usize) -> Result<Self> {
        e.grants(s)?;
        let (h, _) = e.roots[index];
        Ok(Self(Receiver {
            space: s,
            h,
            principal: p,
            instance: e.owner,
        }))
    }
    pub fn directory(h: &'a mut Hosted, v: &ViewLink) -> Result<Self> {
        let (principal, _) = h.module_identity()?;
        let space = h.space_mut();
        let [(_, _, handle, _, _)] = v.grants(space)?;
        Ok(Self(Receiver {
            h: handle,
            principal,
            instance: space.identity(),
            space,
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
            if terminal { 1 } else { 3 },
        )
    }
    pub fn kernel(h: &'a mut Hosted, e: &Exports, terminal: bool) -> Result<Self> {
        let (p, _) = h.module_identity()?;
        Self::resolve(h.space_mut(), e, p, if terminal { 1 } else { 3 })
    }
    pub fn agent_user(m: &'a UserModule) -> Result<Self> {
        let t = &m.thread;
        if t.state != State::Ready || t.pending {
            return Err(BUSY);
        }
        Self::resolve(&t.local, t.exports.as_ref().ok_or(STALE)?, t.principal, 2)
    }
    pub fn agent_kernel(h: &'a mut Hosted, e: &Exports) -> Result<Self> {
        let (p, _) = h.module_identity()?;
        Self::resolve(h.space_mut(), e, p, 2)
    }
    fn oid(&self) -> Result<u64> {
        Ok(require(self.0.space, self.0.h, 6, RECV)?.oid)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Manager,
    Access,
    Directory,
    Agent,
    FileSystem,
}
pub trait Service {
    fn port(&mut self, route: Route) -> Result<Port<'_>>;
    fn process(&mut self, owner: u64, tag: u64, op: u32, payload: &[u8]) -> Result<Answer>;
}
/// Only the managed proxy sees a destination handle. The issuance record
/// cannot be constructed from a Native message or a receiver-supplied H.
enum Destination {
    Local(Target<16>),
    Remote(crate::cspace::ImportDomain<16, 8>),
}
#[derive(Clone, Copy)]
enum Issued {
    Local(Installed),
    Remote { permit: u64, h: u64, branch: u64 },
}
pub struct Proxy {
    target: Destination,
    imports: u64,
    crossed: u64,
    outstanding: bool,
    issuer: Space<32>,
    owner: u64,
    principal: u64,
    notify: u64,
    replies: u64,
}
pub struct Client {
    grant: Issued,
    source: u64,
    tag: u64,
    oid: u64,
    route: Route,
}
impl Proxy {
    pub fn new(n: &Native, audit_partition: bool) -> Result<Self> {
        let mut issuer = Space::new(1);
        let principal = require(&n.module.manager, 7, 6, RECV)?.oid;
        let notify = require(&n.module.manager, 4, 7, SIGNAL)?.oid;
        let target = if audit_partition {
            // Signed workload policy grants this dedicated, fresh space to
            // the protected delivery manager. No grant crosses into EL0.
            let mut t = crate::cspace::ImportDomain::new(2)?;
            issuer.install(1, t.identity(), 4, CREATE | CTL | (1 << 18), false)?;
            t.bind(&mut issuer, principal, 1)?;
            Destination::Remote(t)
        } else {
            let t = Target::create(1)?;
            issuer.install(1, t.id(), 4, CREATE, false)?;
            Destination::Local(t)
        };
        Ok(Self {
            target,
            issuer,
            owner: n.principal(),
            principal,
            notify,
            replies: 0,
            imports: 0,
            crossed: 0,
            outstanding: false,
        })
    }
    pub fn imported(&self) -> (u64, u64) {
        (self.imports, self.crossed)
    }
    pub fn install(&mut self, p: Port<'_>, tag: u64, route: Route) -> Result<Client> {
        let oid = p.oid()?;
        if tag == 0 {
            return Err(INVALID);
        }
        let source = self.issuer.free_handle()?;
        self.issuer
            .install(source, oid, 6, SEND | 4 | 8 | CTL, false)?;
        let request = |method, import| Request {
            number: INVOKE,
            handle: 1,
            method,
            args: [source, SEND, tag, import],
        };
        let built = (|| {
            Ok(match &mut self.target {
                Destination::Local(t) => {
                    Issued::Local(t.give(&mut self.issuer, request(0x403, 0))?)
                }
                Destination::Remote(t) => {
                    if route != Route::Manager
                        || t.give(&mut self.issuer, self.principal, request(0x403, 0), 0)
                            != Err(DENIED)
                    {
                        return Err(DENIED);
                    }
                    let (permit, _) =
                        t.import(&mut self.issuer, self.principal, request(0x404, 0), 0, 0)?;
                    let (h, branch) =
                        match t.give(&mut self.issuer, self.principal, request(0x403, permit), 0) {
                            Ok(v) => v,
                            Err(e) => {
                                self.issuer.close(permit)?;
                                return Err(e);
                            }
                        };
                    self.imports += 1;
                    Issued::Remote { permit, h, branch }
                }
            })
        })();
        let grant = match built {
            Ok(g) => g,
            Err(e) => {
                self.issuer.close(source)?;
                return Err(e);
            }
        };
        Ok(Client {
            grant,
            source,
            oid,
            tag,
            route,
        })
    }
    pub fn verify(&self, c: &Client, p: Port<'_>) -> Result<()> {
        if p.oid()? != c.oid {
            return Err(STALE);
        }
        match (&self.target, c.grant) {
            (Destination::Local(t), Issued::Local(g)) => t.validate(&self.issuer, g),
            (Destination::Remote(t), Issued::Remote { h, branch, .. }) => {
                t.verify(&self.issuer, self.principal, h, branch)
            }
            _ => Err(DENIED),
        }
    }
    pub fn revoke(&mut self, c: Client) -> Result<()> {
        if let Issued::Remote { permit, .. } = c.grant {
            let id = self.issuer.revoke(self.principal, permit)?;
            self.issuer.finish(self.principal, id)?;
        }
        let id = self.issuer.revoke(self.principal, c.source)?;
        self.issuer.finish(self.principal, id)?;
        match (&mut self.target, c.grant) {
            (Destination::Local(t), Issued::Local(g)) => t.withdraw(&mut self.issuer, g),
            (Destination::Remote(t), Issued::Remote { h, .. }) => {
                t.withdraw(&mut self.issuer, self.principal, h)
            }
            _ => Err(DENIED),
        }
    }
    pub fn transact(
        &mut self,
        c: &Client,
        service: &mut impl Service,
        caller: u64,
        op: u32,
        body: &[u8],
    ) -> Result<Answer> {
        if self.outstanding {
            return Err(BUSY);
        }
        if caller != self.owner || body.len() > 56 || op == 0 {
            return Err(DENIED);
        }
        self.verify(c, service.port(c.route)?)?;
        let mut send =
            |sender: &mut Space<16>, h: u64, proof: Option<&mut crate::cspace::ImportedSend>| {
                let partition = sender.partition();
                let mut channel = Channel::<8, 16>::new(
                    sender,
                    self.principal,
                    c.oid,
                    1,
                    &mut self.replies,
                    1,
                    self.notify,
                )?;
                if let Some(v) = proof {
                    channel.bind_import(v)?;
                }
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
                channel.take(service.port(c.route)?.0, 1, 0, &mut ctl)?;
                let id = word(&ctl, 4);
                if word(&ctl, 5) != c.tag
                    || word(&ctl, 7) != self.principal
                    || word(&ctl, 8) != op as u64
                    || word(&ctl, 9) != body.len() as u64
                    || word(&ctl, 10) != partition
                {
                    return Err(DENIED);
                }
                let a = service.process(self.owner, c.tag, op, &ctl[96..96 + body.len()])?;
                a.publish(&mut channel, service.port(c.route)?.0, id)?;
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
                let (head, ack, tail, _) = channel.cursors();
                if (head, ack, tail) != (1, 1, 1) {
                    return Err(BUSY);
                }
                Ok(out)
            };
        match (&mut self.target, c.grant) {
            (Destination::Local(t), Issued::Local(g)) => {
                t.send(&mut self.issuer, g, |s, h| send(s, h, None))
            }
            (Destination::Remote(t), Issued::Remote { h, .. }) => {
                let out = t.send(&mut self.issuer, h, 0, |s, v| send(s, h, Some(v)))?;
                self.crossed += 1;
                Ok(out)
            }
            _ => Err(DENIED),
        }
    }
}
/// A private typed file proxy endpoint. It is scoped to the instance and
/// never advertised as a module export, Manager or Access.
pub struct FilePort {
    space: Space<32>,
    principal: u64,
}
impl FilePort {
    pub fn open() -> Result<Self> {
        let principal = fresh()?;
        let mut space = Space::new(1);
        space.ensure_instance()?;
        space.install(1, principal + 1, 6, RECV, false)?;
        Ok(Self { space, principal })
    }
    pub fn receiver(&self) -> Port<'_> {
        Port(Receiver {
            space: &self.space,
            h: 1,
            principal: self.principal,
            instance: self.space.identity(),
        })
    }
    pub fn close(mut self) -> Result<()> {
        self.space.close(1)
    }
}
