//! One external-ABI AArch64 user thread on a private CPU translation root.
//! Bounded bootstrap profile, with a fenced stopped-thread handoff.
//! The owner keeps all frames and both spaces live through final TLBI.
use super::*;
use crate::invoke::{INVOKE, NO_CALL, NO_METHOD, Reply, Request};
use core::sync::atomic::{AtomicU64, Ordering};

const SEND: u64 = 1 << 10;
const THREAD: u64 = 1;
const HANDLER: u64 = 5;
const USER: [u64; 4] = [0x11, 0x12, 0x13, 0x14];
static NEXT: AtomicU64 = AtomicU64::new(1 << 46);
fn fresh(n: u64) -> Result<u64> {
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(n))
        .map_err(|_| EXHAUSTED)
}

#[derive(Clone, Copy)]
pub struct Layout {
    pub root: u64,
    pub code: u64,
    pub stack: u64,
    pub tls: u64,
    pub tx: u64,
    pub rx: u64,
}

impl Layout {
    fn validate(&self, win: u64) -> Result<()> {
        let regions = [
            (self.code, 4096),
            (self.stack, 4096),
            (self.tls, 4096),
            (self.tx, win),
            (self.rx, win),
        ];
        if self.root == 0 || self.root % 4096 != 0 || win == 0 || win % 4096 != 0 {
            return Err(INVALID);
        }
        for (i, &(base, size)) in regions.iter().enumerate() {
            let end = base.checked_add(size).ok_or(RANGE)?;
            if base == 0
                || base % 4096 != 0
                || end > 1 << 47
                || regions[..i].iter().any(|&(a, l)| a < end && a + l > base)
            {
                return Err(RANGE);
            }
        }
        Ok(())
    }
    fn context(&self, c: &[u64; 44]) -> Result<()> {
        let [machine, pc, sp, tls, reserved, flags, kind, size, ..] = *c;
        if machine != 183
            || pc % 4 != 0
            || !(self.code..self.code + 4096).contains(&pc)
            || sp % 16 != 0
            || !(self.stack + 16..=self.stack + 4096).contains(&sp)
            || !(self.tls..self.tls + 4096).contains(&tls)
            || reserved != 0
            || flags & !0xf0000000 != 0
            || kind != 2
            || size != 520
            || c[39..] != [0; 5]
        {
            return Err(INVALID);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct Cpu {
    pub context: [u64; 44],
    pub extended: [u64; 65],
}
#[derive(Clone, Copy, PartialEq)]
enum State {
    Stopped,
    Ready,
    Running,
    Pending,
    Taken,
    Dead,
}

/// The platform creates the management root before delegating the KHS1
/// receiver. A receiver alone cannot create or retarget a sending branch.
pub struct Route {
    manager: Space<8>,
    local: u64,
    view: View,
}
impl Route {
    /// Boot-only provisioning of a second independently tagged ABI
    /// sender. Requires the original unpublished management authority,
    /// never the receiver alone. Neither thread can mint new senders.
    pub fn extra_sender(&self) -> Result<Self> {
        let parent = require(&self.manager, HANDLER, 6, 2 | CTL | SEND)?;
        if parent.oid != self.view.oid {
            return Err(DENIED);
        }
        let mut manager = Space::new(self.manager.partition());
        manager.install(HANDLER, parent.oid, 6, 2 | CTL | SEND, true)?;
        Ok(Self {
            manager,
            local: self.local,
            view: self.view,
        })
    }
    pub fn install(owner: &mut Hosted, local: u64) -> Result<Self> {
        let oid = fresh(1)?;
        let mut manager = Space::new(1);
        manager.install(HANDLER, oid, 6, 2 | CTL | SEND | BIND | (1 << 11), true)?;
        let dest = owner.space_mut();
        if dest.partition() != manager.partition() {
            return Err(DENIED);
        }
        dest.install(local, oid, 6, BIND | (1 << 11), true)?;
        Ok(Self {
            manager,
            local,
            view: dest.lookup(local)?,
        })
    }
}

#[derive(Clone, Copy)]
struct Transfer {
    ticket: u64,
    to: Option<(u64, u64, View)>,
}

pub struct External {
    home: u64,
    target: Option<(u64, View)>,
    transfer: Option<Transfer>,
    receiver: (u64, View),
    endpoint: u64,
    layout: Layout,
    local: Space<8>,
    manager: Space<8>,
    sender: u64,
    state: State,
    seq: u64,
    decision: u64,
    work: u64,
    stop: u64,
    fault: u64,
    cpu: Cpu,
    staged: Option<[u64; 65]>,
}

fn body(c: &Control, op: u64, size: usize, n: usize) -> Result<&[u8]> {
    if word(c, 0) != 0x1_31434947
        || word(c, 1) != (op | ((32 + size as u64) << 32) | ((n as u64) << 48))
        || word(c, 3) != 0
        || c[32 + size..].iter().any(|&v| v != 0)
    {
        return Err(BAD_ABI);
    }
    Ok(&c[32..32 + size])
}

impl External {
    /// Called by the pinned mapping backend after reserving an empty domain
    /// 1 root. The manager, CSpace, and all identifiers are private. No
    /// endpoint or control capability is installed in the user space.
    pub fn configure(
        boot: &BootInfo<'_>,
        owner: &Hosted,
        route: Route,
        layout: Layout,
        args: [u64; 4],
        sp: u64,
        rx: &mut [u8],
    ) -> Result<Self> {
        if boot.machine() != 183
            || boot.page() != 4096
            || rx.len() as u64 != boot.window_bytes()
            || rx.len() < 384
        {
            return Err(INVALID);
        }
        layout.validate(boot.window_bytes())?;
        let Route {
            mut manager,
            local: h,
            view,
        } = route;
        let receiver = owner.fault_receiver(h)?;
        if receiver.1 != view {
            return Err(DENIED);
        }
        let base = fresh(6)?;
        for (idx, (ty, rights)) in [
            (5, CTL | BIND | RUN),
            (4, Q | BIND | CREATE),
            (3, Q | BIND | 256),
            (7, Q | WAIT | SIGNAL | BIND),
        ]
        .into_iter()
        .enumerate()
        {
            manager.install(idx as u64 + 1, base + idx as u64, ty, rights, true)?;
        }
        let tag = base + 5;
        let sender = manager.derive(HANDLER, SEND, tag)?;
        let mut tx = [0; 1024];
        output(
            &mut tx,
            0x520,
            &[
                2,
                3,
                4,
                layout.tx,
                layout.rx,
                layout.code,
                sp,
                layout.tls,
                args[0],
                args[1],
                args[2],
                args[3],
                0,
                1,
                sender,
                tag,
            ],
        );
        let cpu = configure_user(&manager, &layout, &tx, receiver.1.oid)?;
        let mut local = Space::<8>::new(1);
        for (idx, (ty, rights)) in [(5, Q | WAIT | SIGNAL), (4, Q), (3, Q), (7, Q | WAIT)]
            .into_iter()
            .enumerate()
        {
            local.install(USER[idx], base + idx as u64, ty, rights, true)?;
        }
        let principal = base + 4;
        rx.fill(0);
        write(
            rx,
            &[
                0x1_31525147,
                256 | (u64::from(boot.order()) << 32) | (12 << 40) | (183 << 48),
                boot.window_bytes(),
                1,
                boot.features(),
                layout.tx,
                layout.rx,
                USER[3],
            ],
        );
        write(&mut rx[192..], &[1]);
        write(
            &mut rx[256..],
            &[
                0x1_31545347,
                USER[0],
                USER[1],
                USER[2],
                USER[3],
                0,
                1,
                principal,
                boot.nonce(),
                0,
                boot.cpu_count(),
                boot.clock_hz(),
                boot.features(),
                boot.va_bits().into(),
                boot.pa_bits().into(),
                0,
            ],
        );
        Ok(Self {
            receiver,
            home: boot
                .cpus()
                .find(|cpu| cpu.hwid == boot.boot_cpu())
                .ok_or(INVALID)?
                .index
                .into(),
            target: None,
            transfer: None,
            endpoint: h,
            layout,
            local,
            manager,
            sender,
            state: State::Stopped,
            seq: 1,
            decision: 0,
            work: 0,
            stop: fresh(1)?,
            fault: 0,
            cpu,
            staged: None,
        })
    }
    pub fn scheduler_identity(&self) -> Result<(u64, u64)> {
        let thread = require(&self.manager, THREAD, 5, RUN)?;
        Ok((thread.oid, self.receiver.0))
    }
    pub fn sequence(&self) -> u64 {
        self.seq
    }
    pub fn home(&self) -> u64 {
        self.home
    }

    /// 0523 for an already off-stack external thread. The unique supervisor
    /// first obtains a physical return and saves its context. A taken Fault
    /// stays with its original receiver until 0613 has committed.
    pub fn request_stop(&mut self, seq: u64) -> Result<u64> {
        require(&self.manager, THREAD, 5, CTL)?;
        if seq != self.seq {
            return Err(STALE);
        }
        if self.transfer.is_some()
            || !matches!(self.state, State::Ready | State::Pending | State::Taken)
        {
            return Err(BUSY);
        }
        let ticket = fresh(1)?;
        self.transfer = Some(Transfer { ticket, to: None });
        Ok(ticket)
    }

    /// 0524. The destination SCHED is retained and checked again on
    /// completion and on every execution permit. No running handoff.
    pub fn move_stopped(
        &mut self,
        seq: u64,
        dst: u64,
        first: &Space<256>,
        boot: &BootInfo<'_>,
    ) -> Result<u64> {
        require(&self.manager, THREAD, 5, RUN)?;
        if seq != self.seq {
            return Err(STALE);
        }
        if self.transfer.is_some() || self.state != State::Stopped || self.fault != 0 {
            return Err(BUSY);
        }
        if dst == self.home
            || !boot
                .cpus()
                .any(|c| u64::from(c.index) == dst && c.flags & 2 != 0)
        {
            return Err(INVALID);
        }
        let h = boot
            .grants()
            .enumerate()
            .find_map(|(i, g)| {
                (g.kind == 6 && g.id == dst).then_some(crate::invoke::FIRST_GRANT + i as u64)
            })
            .ok_or(DENIED)?;
        let grant = require(first, h, 4, 1 << 17)?;
        if grant.oid != h {
            return Err(DENIED);
        }
        let ticket = fresh(1)?;
        self.transfer = Some(Transfer {
            ticket,
            to: Some((dst, h, grant)),
        });
        Ok(ticket)
    }
    pub fn finish_transfer(&mut self, ticket: u64, first: &Space<256>) -> Result<(u64, u64)> {
        let t = self.transfer.filter(|t| t.ticket == ticket).ok_or(STALE)?;
        let seq = self.seq.checked_add(1).ok_or(EXHAUSTED)?;
        if t.to.is_none() && self.fault != 0 {
            return Err(AGAIN);
        }
        if self.state == State::Dead {
            return Err(STALE);
        }
        let result = if let Some((dst, h, v)) = t.to {
            require(&self.manager, THREAD, 5, RUN)?;
            if require(first, h, 4, 1 << 17)? != v {
                return Err(STALE);
            }
            self.target = Some((h, v));
            self.home = dst;
            dst
        } else {
            require(&self.manager, THREAD, 5, CTL)?;
            self.stop = fresh(1)?;
            self.state = State::Stopped;
            self.stop
        };
        self.transfer = None;
        self.seq = seq;
        Ok((seq, result))
    }
    pub fn ready(&mut self, seq: u64) -> Result<()> {
        if self.transfer.is_some() {
            return Err(BUSY);
        }
        require(&self.manager, THREAD, 5, RUN)?;
        if seq != self.seq {
            return Err(STALE);
        }
        if self.state != State::Stopped {
            return Err(BUSY);
        }
        self.seq = seq.checked_add(1).ok_or(EXHAUSTED)?;
        self.state = State::Ready;
        Ok(())
    }
    pub fn run(&mut self, root: u64, decision: u64) -> Result<Cpu> {
        if self.target.is_some() {
            return Err(DENIED);
        }
        self.permit(root, decision)
    }
    pub fn run_moved(
        &mut self,
        root: u64,
        decision: u64,
        dst: u64,
        first: &Space<256>,
    ) -> Result<Cpu> {
        let (h, v) = self.target.ok_or(DENIED)?;
        if dst != self.home || require(first, h, 4, 1 << 17)? != v {
            return Err(DENIED);
        }
        self.permit(root, decision)
    }
    fn permit(&mut self, root: u64, decision: u64) -> Result<Cpu> {
        if self.transfer.is_some() {
            return Err(BUSY);
        }
        if self.state != State::Ready {
            return Err(BUSY);
        }
        if root != self.layout.root || decision <= self.decision {
            return Err(DENIED);
        }
        require(&self.local, USER[2], 3, Q)?;
        require(&self.manager, THREAD, 5, RUN)?;
        self.seq = self.seq.checked_add(2).ok_or(EXHAUSTED)?;
        self.state = State::Running;
        self.decision = decision;
        Ok(self.cpu)
    }
    /// The backend has returned from EL0 with the inactive root restored.
    /// Only an actual SVC may pass syscall=true. PC is the architectural ELR.
    pub fn save(&mut self, decision: u64, cpu: Cpu, syscall: bool) -> Result<()> {
        if self.state != State::Running || decision != self.decision {
            return Err(STALE);
        }
        self.layout.context(&cpu.context)?;
        let seq = self.seq.checked_add(1).ok_or(EXHAUSTED)?;
        if syscall {
            let handler = require(&self.manager, self.sender, 6, SEND)?;
            if handler.oid != self.receiver.1.oid || cpu.context[1] < self.layout.code + 4 {
                return Err(DENIED);
            }
            let stop = fresh(2)?;
            self.work = self.work.checked_add(1).ok_or(EXHAUSTED)?;
            self.stop = stop;
            self.fault = stop + 1;
            self.state = State::Pending;
        } else {
            self.state = State::Ready;
        }
        self.seq = seq;
        self.cpu = cpu;
        Ok(())
    }
    pub fn kick(&mut self) -> Result<u64> {
        if !matches!(self.state, State::Pending | State::Taken) {
            return Err(BUSY);
        }
        self.work = self.work.checked_add(1).ok_or(EXHAUSTED)?;
        Ok(self.work)
    }
    pub fn exited(&self) -> bool {
        self.state == State::Dead
    }
    pub fn invoke(&mut self, owner: &Hosted, req: Request, control: &mut Control) -> Reply {
        if req.number != INVOKE {
            return Reply::error(NO_CALL);
        }
        let caller = match owner.fault_receiver(req.handle) {
            Ok(v) => v,
            Err(code) => return Reply::error(code),
        };
        if req.handle != self.endpoint || caller != self.receiver {
            return Reply::error(DENIED);
        }
        self.dispatch(req.method, req.args, control)
            .unwrap_or_else(Reply::error)
    }

    fn trap(&self, op: u64, c: &mut Control) -> Result<()> {
        let ctx = &self.cpu.context;
        let mut trap = [0; 20];
        trap[..12].copy_from_slice(&[
            self.fault,
            self.manager.lookup(THREAD)?.oid,
            1,
            self.stop,
            self.work,
            self.manager.lookup(self.sender)?.tag,
            1,
            183,
            ctx[1] - 4,
            ctx[1],
            ctx[2],
            ctx[8 + 8],
        ]);
        trap[14..].copy_from_slice(&ctx[8..14]);
        output(c, op, &trap);
        Ok(())
    }

    fn dispatch(&mut self, op: u64, [id, a, b, d]: [u64; 4], c: &mut Control) -> Result<Reply> {
        if op == 0x610 {
            if [id, a, b, d] != [0; 4] {
                return Err(INVALID);
            }
            if self.state != State::Pending {
                return Err(AGAIN);
            }
            self.trap(op, c)?;
            self.state = State::Taken;
            return Ok(Reply(0, self.fault, self.work));
        }
        if !(0x611..=0x614).contains(&op) {
            return Err(NO_METHOD);
        }
        if self.state != State::Taken || self.fault != id {
            return Err(STALE);
        }
        match op {
            0x611 if [a, b, d] == [0; 3] => {
                output(c, op, &self.cpu.context);
                Ok(Reply(0, self.work, 0))
            }
            0x614 if [a, b, d] == [0; 3] => {
                self.trap(op, c)?;
                Ok(Reply(0, self.work, 1))
            }
            0x612 if d <= 1 => {
                if (a | b) & 7 != 0 || b == 0 || a.checked_add(b).is_none_or(|end| end > 520) {
                    return Err(RANGE);
                }
                let range = (a / 8) as usize..((a + b) / 8) as usize;
                if d == 0 {
                    output(c, op, &self.cpu.extended[range]);
                    c[14..16].copy_from_slice(&(b as u16).to_le_bytes());
                } else {
                    let bytes = body(c, op, b as usize, b as usize)?;
                    let staged = self.staged.get_or_insert(self.cpu.extended);
                    for (i, v) in staged[range].iter_mut().enumerate() {
                        *v = word(bytes, i);
                    }
                }
                Ok(Reply(0, 520, b))
            }
            0x613 if a <= 4 && (matches!(a, 0 | 3) || b == 0) => {
                if a != 3 && d != self.work {
                    return Ok(Reply(AGAIN, self.work, 0));
                }
                let seq = self.seq.checked_add(1).ok_or(EXHAUSTED)?;
                match a {
                    0 => self.cpu.context[8] = b,
                    1 | 4 => self.cpu.context[1] -= 4,
                    2 => {
                        let bytes = body(c, op, 352, 1)?;
                        let ctx = core::array::from_fn(|i| word(bytes, i));
                        self.layout.context(&ctx)?;
                        if let Some(ext) = self.staged {
                            if ext[64] & !0x07c09f00_f800009f != 0 {
                                return Err(INVALID);
                            }
                            self.cpu.extended = ext;
                        }
                        self.cpu.context = ctx;
                    }
                    _ => {}
                }
                self.state = if a == 3 {
                    self.transfer = None;
                    State::Dead
                } else if self.transfer.is_some() {
                    State::Stopped
                } else {
                    State::Ready
                };
                self.fault = 0;
                self.staged = None;
                self.seq = seq;
                Ok(Reply(0, 0, 0))
            }
            _ => Err(INVALID),
        }
    }
}

fn configure_user(manager: &Space<8>, layout: &Layout, tx: &Control, endpoint: u64) -> Result<Cpu> {
    let bytes = body(tx, 0x520, 128, 1)?;
    let [
        space,
        address,
        notify,
        t,
        r,
        pc,
        sp,
        tls,
        x0,
        x1,
        x2,
        x3,
        cpu,
        mode,
        h,
        tag,
    ] = core::array::from_fn(|i| word(bytes, i));
    require(manager, THREAD, 5, CTL | BIND)?;
    require(manager, space, 4, Q | BIND | CREATE)?;
    require(manager, address, 3, Q | BIND | 256)?;
    require(manager, notify, 7, Q | WAIT | SIGNAL | BIND)?;
    let send = require(manager, h, 6, SEND)?;
    if send.oid != endpoint
        || send.tag != tag
        || tag == 0
        || mode != 1
        || cpu != 0
        || (t, r) != (layout.tx, layout.rx)
    {
        return Err(DENIED);
    }
    let mut context = [0; 44];
    context[..12].copy_from_slice(&[183, pc, sp, tls, 0, 0, 2, 520, x0, x1, x2, x3]);
    layout.context(&context)?;
    Ok(Cpu {
        context,
        extended: [0; 65],
    })
}
