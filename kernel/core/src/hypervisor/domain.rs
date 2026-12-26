//! Boot VM ownership. A pinned CPU, ordinary RAM and a live kind-7 source
//! must all belong to the caller. Hold the leases through the final TLBI.
use super::*;
use crate::{
    boot::BootInfo,
    cspace::{Space, View},
    invoke::{FIRST_GRANT, INVOKE, Request},
    untyped::Shape,
};
use core::sync::atomic::{AtomicU64, Ordering};

const DOMAIN: u64 = 1 << 19;
const SCHED: u64 = 1 << 17;
const CREATE: u64 = 512;
const Q: u64 = 1;
const CTL: u64 = 16;
const BIND: u64 = 1 << 15;
const RUN: u64 = 1 << 14;
const RUNNER: u64 = Q | 32 | 64 | RUN;
const ROOT_RIGHTS: u64 = Q | CTL | BIND | 256;
const VCPU_RIGHTS: u64 = RUNNER | CTL | BIND | 4096 | 2;
const AUTH: u64 = 1;
const ROOT: u64 = 2;
const VCPU: u64 = 3;
const THREAD: u64 = 11;
const NOTIFY: u64 = 19;
const EXEC: u64 = 27;
const RAM: u64 = 35;
const CPU: u64 = 36;
const ACCESS: u64 = 37;
mod devices;
pub const RESERVE_BYTES: u64 = 256 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backing {
    pub ram: u64,
    pub bytes: u64,
    pub tables: u64,
}
impl Backing {
    fn fits(self, base: u64, len: u64) -> bool {
        let Some(end) = base.checked_add(len) else {
            return false;
        };
        let Some(top) = self.ram.checked_add(self.bytes) else {
            return false;
        };
        let Some(limit) = self.tables.checked_add(RESERVE_BYTES) else {
            return false;
        };
        base <= self.ram
            && base <= self.tables
            && self.bytes != 0
            && top <= end
            && limit <= end
            && (limit <= self.ram || top <= self.tables)
            && (self.ram | self.bytes | self.tables) & 4095 == 0
    }
}

/// Protected resource names resolved by the HAL, never by a service request.
pub struct Sources {
    pub authority: u64,
    pub cpu: u64,
    pub ram: u64,
    pub base: u64,
    pub len: u64,
    pub features: u64,
}

#[must_use = "release after restoring the host and retiring translations"]
pub struct Lease {
    instance: u64,
    handles: [u64; 3],
    uses: [u64; 3],
    views: [View; 3],
    features: u64,
    backing: Backing,
    producer: Option<(View, u64)>,
    consumed: bool,
}

/// A single-use permission to install precisely these two physical extents.
pub struct Launch {
    backing: Backing,
    views: [View; 3],
    features: u64,
    partition: u64,
    producer: Option<View>,
}

impl BootInfo<'_> {
    pub fn lease_vm(&self, s: &mut Space<256>, b: Backing) -> Result<Lease, i64> {
        let mut sources = Sources {
            authority: 0,
            cpu: 0,
            ram: 0,
            base: 0,
            len: 0,
            features: self.features(),
        };
        if self.machine() != 183 || self.features() & 0x808 != 0x808 {
            return Err(UNSUPPORTED);
        }
        for (i, g) in self.grants().enumerate() {
            let h = FIRST_GRANT + i as u64;
            match g.kind {
                7 => sources.authority = h,
                6 if g.id == 0 => sources.cpu = h,
                1 if g.aux[1] == 0 && b.fits(g.base, g.bytes) => {
                    sources.ram = h;
                    sources.base = g.base;
                    sources.len = g.bytes;
                }
                _ => continue,
            }
            if s.lookup(h)?.oid != h {
                return Err(DENIED);
            }
        }
        let mut lease = Lease::acquire(s, sources, b)?;
        if self.features() & 4096 != 0 {
            let h = crate::invoke::SELF;
            let grant = s.lookup(h).and_then(|v| {
                if v.ty != 5 || v.oid != h {
                    return Err(DENIED);
                }
                Ok((v, s.admit(h, Q | BIND)?))
            });
            match grant {
                Ok(item) => lease.producer = Some(item),
                Err(error) => {
                    lease.release(s)?;
                    return Err(error);
                }
            }
        }
        Ok(lease)
    }
}

impl Lease {
    /// For a platform owning a verified boot resource directory. Bind each
    /// descriptor to its corresponding protected CSpace root before calling.
    pub fn acquire<const N: usize>(
        s: &mut Space<N>,
        src: Sources,
        b: Backing,
    ) -> Result<Self, i64> {
        if src.features & 0x808 != 0x808 {
            return Err(UNSUPPORTED);
        }
        if !b.fits(src.base, src.len) {
            return Err(RANGE);
        }
        let instance = s.ensure_instance()?;
        let handles = [src.authority, src.cpu, src.ram];
        let views = [
            s.lookup(handles[0])?,
            s.lookup(handles[1])?,
            s.lookup(handles[2])?,
        ];
        let mut uses = [0; 3];
        for (i, (ty, rights)) in [(4, DOMAIN), (4, SCHED), (1, CREATE | CTL)]
            .into_iter()
            .enumerate()
        {
            let granted = if views[i].ty != ty {
                Err(crate::invoke::WRONG_TYPE)
            } else {
                s.admit(handles[i], rights)
            };
            match granted {
                Ok(id) => uses[i] = id,
                Err(err) => {
                    for &id in &uses[..i] {
                        s.complete(id)?;
                    }
                    return Err(err);
                }
            }
        }
        Ok(Self {
            instance,
            handles,
            uses,
            views,
            features: src.features,
            backing: b,
            consumed: false,
            producer: None,
        })
    }
    pub fn consume<const N: usize>(&mut self, s: &Space<N>) -> Result<Launch, i64> {
        if self.consumed || self.instance != s.identity() {
            return Err(STALE);
        }
        for (h, v) in self.handles.into_iter().zip(self.views) {
            if s.lookup(h)? != v {
                return Err(DENIED);
            }
        }
        if let Some((v, _)) = self.producer
            && s.lookup(crate::invoke::SELF)? != v
        {
            return Err(DENIED);
        }
        self.consumed = true;
        Ok(Launch {
            backing: self.backing,
            views: self.views,
            features: self.features,
            partition: s.partition(),
            producer: self.producer.map(|(v, _)| v),
        })
    }
    pub fn release<const N: usize>(self, s: &mut Space<N>) -> Result<(), i64> {
        if self.instance != s.identity() {
            return Err(DENIED);
        }
        if let Some((_, id)) = self.producer {
            s.complete(id)?;
        }
        for id in self.uses {
            s.complete(id)?;
        }
        Ok(())
    }
}

/// Layout of a prepared AArch64 boot domain. The backing reservation includes
/// four table pages, an owner record, software leaves and saved contexts.
pub fn layout<const N: usize>(
    s: &Space<N>,
    ram: u64,
    auth_oid: u64,
    flags: u64,
    shape: Shape,
) -> Result<(u64, u64), i64> {
    let source = s.lookup(ram)?;
    if source.ty != 1 {
        return Err(crate::invoke::WRONG_TYPE);
    }
    if source.rights & Q == 0 {
        return Err(DENIED);
    }
    let [ty, rights, a, b, c, d, e, z] = shape;
    if z != 0 || flags > 1 {
        return Err(INVALID);
    }
    if rights & (Q | CTL) != Q | CTL {
        return Err(DENIED);
    }
    match (ty, flags) {
        (3, 1) => {
            if a != 3 || rights & !(ROOT_RIGHTS | 32 | 64 | 14) != 0 {
                return Err(INVALID);
            }
            let auth = s.lookup(e)?;
            if auth.ty != 4 || auth.rights & DOMAIN == 0 || auth.oid != auth_oid {
                return Err(DENIED);
            }
            if b != 12 || c != 32 {
                return Err(UNSUPPORTED);
            }
            if !(1..=1024).contains(&d) {
                return Err(RANGE);
            }
            Ok((4096, 65536 + d.div_ceil(128) * 4096))
        }
        (9, 0) => {
            if b | c | d | e != 0 || rights & !(VCPU_RIGHTS | 12) != 0 {
                return Err(INVALID);
            }
            let root = s.lookup(a)?;
            if root.ty != 3 || root.rights & CTL == 0 {
                return Err(DENIED);
            }
            Ok((4096, 16384))
        }
        _ => Err(INVALID),
    }
}

/// Private monotone allocator over the pinned metadata extent. No service
/// can choose the destination slot or inspect a page-table physical address.
struct Pool {
    offset: u64,
    authority: u64,
    oid: u64,
}
impl Pool {
    fn invoke(
        &mut self,
        s: &mut Space<40>,
        req: Request,
        tx: &[u8; 1024],
        dest: u64,
    ) -> Result<(u64, u64), i64> {
        use crate::invoke::{NO_CALL, NO_METHOD, WRONG_TYPE};
        if req.number != INVOKE {
            return Err(NO_CALL);
        }
        let op = req.method as u32;
        let needed = match op {
            0x101 => Q,
            0x102 => CREATE,
            _ => return Err(NO_METHOD),
        };
        let src = s.lookup(req.handle)?;
        if src.ty != 1 {
            return Err(WRONG_TYPE);
        }
        if req.handle != RAM || src.rights & needed == 0 {
            return Err(DENIED);
        }
        super::invoke::input(tx, op, 64, 1)?;
        let shape = super::invoke::words::<8>(&tx[32..]);
        let (align, len) = layout(s, RAM, self.authority, req.method >> 32, shape)?;
        if op == 0x101 {
            if req.args != [0; 4] {
                return Err(INVALID);
            }
            return Ok((align, len));
        }
        let [offset, bytes, z, w] = req.args;
        if z | w != 0 {
            return Err(INVALID);
        }
        if !offset.is_multiple_of(align) || bytes != len {
            return Err(RANGE);
        }
        if offset < self.offset {
            return Err(BUSY);
        }
        let next = offset
            .checked_add(len)
            .filter(|&end| end <= RESERVE_BYTES)
            .ok_or(crate::cspace::NO_RESOURCE)?;
        if (shape[0] == 3 && (dest != ROOT || shape[5] != 1024))
            || (shape[0] == 9 && (shape[2] != ROOT || !(VCPU..THREAD).contains(&dest)))
        {
            return Err(DENIED);
        }
        let oid = self.oid + dest - ROOT;
        s.install(dest, oid, shape[0] as u16, shape[1], true)?;
        self.offset = next;
        Ok((dest, oid))
    }
}

// Each 090C binding has one local Notification. Only the scheduling
// domain can name the 0703 waiter; the monitor never gets its ticket.
struct Channel {
    notification: crate::ipc::Notification<1>,
    sleeper: Option<(Run, u64, u64)>,
}

pub struct Domain {
    devices: devices::Endpoints,
    channels: [Channel; 8],
    pub vm: Vm,
    space: Space<40>,
    host: Host,
    authority: u64,
    count: u64,
    decision: u64,
    active: Option<(Run, u64)>,
    charged: [u64; 8],
    tx: [u8; 1024],
    rx: [u8; 1024],
}

impl Launch {
    pub fn backing(&self) -> Backing {
        self.backing
    }
    pub fn create(self, count: u64, frequency: u64) -> Result<Domain, i64> {
        static NEXT: AtomicU64 = AtomicU64::new(1 << 46);
        if !(1..=8).contains(&count) || frequency == 0 {
            return Err(RANGE);
        }
        let oid = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(64))
            .map_err(|_| EXHAUSTED)?;
        let mut space = Space::<40>::new(self.partition);
        let [auth, cpu, ram] = self.views;
        for (h, v, mask) in [
            (AUTH, auth, DOMAIN),
            (CPU, cpu, SCHED),
            (RAM, ram, Q | CREATE | CTL),
        ] {
            if v.rights & mask != mask {
                return Err(DENIED);
            }
            space.install(h, v.oid, v.ty, mask, true)?;
        }
        let mut pool = Pool {
            offset: 0,
            authority: auth.oid,
            oid,
        };
        let mut create =
            |s: &mut Space<40>, handle: u64, flags: u64, shape: Shape| -> Result<(), i64> {
                let mut control = [0; 1024];
                super::invoke::header(&mut control, 0x101, 1, 64);
                super::invoke::put(&mut control[32..], &shape);
                let mut req = Request {
                    number: INVOKE,
                    handle: RAM,
                    method: 0x101 | (flags << 32),
                    args: [0; 4],
                };
                let (alignment, len) = pool.invoke(s, req, &control, handle)?;
                let offset = pool
                    .offset
                    .checked_next_multiple_of(alignment)
                    .ok_or(RANGE)?;
                req.args = [offset, len, 0, 0];
                req.method += 1;
                control[8..12].copy_from_slice(&0x102u32.to_le_bytes());
                pool.invoke(s, req, &control, handle)?;
                Ok(())
            };
        create(
            &mut space,
            ROOT,
            1,
            [3, ROOT_RIGHTS | 2 | 32 | 64, 3, 12, 32, 1024, AUTH, 0],
        )?;
        space.derive_at(ROOT, Q | 32 | 64, 0, Some(ACCESS))?;
        for i in 0..count {
            create(
                &mut space,
                VCPU + i,
                0,
                [9, VCPU_RIGHTS, ROOT, 0, 0, 0, 0, 0],
            )?;
            space.install(THREAD + i, oid + THREAD + i, 5, Q | CTL | BIND | RUN, true)?;
            space.install(
                NOTIFY + i,
                oid + NOTIFY + i,
                7,
                Q | 4096 | 8192 | BIND,
                true,
            )?;
            space.derive_at(VCPU + i, RUNNER, 0, Some(EXEC + i))?;
        }
        Ok(Domain {
            devices: devices::Endpoints::install(&mut space, oid, self.producer)?,
            channels: core::array::from_fn(|i| Channel {
                notification: crate::ipc::Notification::new(oid + NOTIFY + i as u64),
                sleeper: None,
            }),
            vm: Vm::new(oid, 1)?,
            space,
            host: Host {
                features: self.features,
                cpu_mask: 1,
                frequency,
                ipa_bits: 32,
            },
            authority: auth.oid,
            count,
            decision: 0,
            active: None,
            charged: [0; 8],
            tx: [0; 1024],
            rx: [0; 1024],
        })
    }
}

impl Domain {
    /// Hardware-counter charge, excluding monitor and off-CPU intervals.
    pub fn charged_ticks(&self) -> [u64; 8] {
        self.charged
    }

    pub fn runner(&self, id: u64, generation: u64) -> Result<Run, i64> {
        if id >= self.count {
            return Err(RANGE);
        }
        let thread = self.space.lookup(THREAD + id)?;
        if thread.rights & RUN == 0 {
            return Err(DENIED);
        }
        Ok(Run {
            caller: Caller {
                thread: thread.oid,
                principal: thread.oid,
                exec_gen: 1,
                direct: false,
            },
            id,
            generation,
        })
    }
    fn call(
        &mut self,
        op: u32,
        id: u64,
        args: [u64; 4],
        body: &[u64],
        counter: u64,
    ) -> Result<Outcome, i64> {
        let runner = self.runner(id, args[0])?;
        let executing = matches!(op, 0x903..=0x906 | 0x90d);
        let caller = if executing {
            runner.caller
        } else {
            Caller {
                thread: 1,
                principal: 1,
                exec_gen: 1,
                direct: false,
            }
        };
        let handle = if op < 0x900 {
            ROOT
        } else if executing {
            EXEC + id
        } else {
            VCPU + id
        };
        let binding = if op == 0x326 {
            self.devices.grant(&self.space, caller, body)?
        } else if op == 0x90c {
            Some(Binding {
                owner: runner.caller,
                notify_oid: self.space.lookup(NOTIFY + id)?.oid,
                mask: 1 << id,
                branch: self.space.lookup(THREAD + id)?.branch,
            })
        } else {
            None
        };
        let permit = if op == 0x905 {
            if self.active.is_some() || self.space.lookup(CPU)?.rights & SCHED == 0 {
                return Err(BUSY);
            }
            let next = self.decision.checked_add(1).ok_or(EXHAUSTED)?;
            Some(Permit {
                host_cpu: 0,
                map_version: self.vm.version,
                runner,
                decision: next,
                budget: self.host.frequency.div_ceil(1000),
            })
        } else {
            None
        };
        if !body.is_empty() {
            super::invoke::header(&mut self.tx, op, 1, body.len() * 8);
            super::invoke::put(&mut self.tx[32..], body);
        }
        let req = Request {
            number: INVOKE,
            handle,
            method: op as u64,
            args,
        };
        let ctx = Context {
            caller,
            host: self.host,
            authority_oid: self.authority,
            counter,
            guest_root: self.vm.oid,
            binding,
            permit,
            ram: None,
        };
        self.vm
            .invoke(&mut self.space, req, ctx, &self.tx, &mut self.rx)
    }
    fn done(
        &mut self,
        op: u32,
        id: u64,
        args: [u64; 4],
        body: &[u64],
        counter: u64,
    ) -> Result<(u64, u64), i64> {
        match self.call(op, id, args, body, counter)? {
            Outcome::Done(x, y) => Ok((x, y)),
            // With this single hardware owner, invocation is serialized
            // with every guest exit. The HAL drains translations before
            // requesting final retirement.
            Outcome::Pending(mut t) => {
                if self.active.is_some() {
                    return Err(BUSY);
                }
                t.acknowledge(&mut self.vm, &mut self.space)?;
                t.finish(&mut self.space, 1, t.id())
            }
            Outcome::Enter(..) => Err(INVALID),
        }
    }
    pub fn setup(&mut self, private: bool) -> Result<(), i64> {
        self.setup_links(private, false)
    }
    pub fn setup_links(&mut self, private: bool, enable: bool) -> Result<(), i64> {
        self.done(
            0x320,
            0,
            [AUTH, 0, 0, 0],
            &[
                1,
                self.count,
                256,
                1,
                self.host.frequency,
                private as u64 | (enable as u64) << 1,
                if enable { 7 } else { 0 },
                0x08000000,
                0x02030000,
                0,
            ],
            0,
        )?;
        if enable {
            self.install_links(private)?;
        }
        Ok(())
    }
    pub fn configure(&mut self, id: u64, pc: u64, args: [u64; 2]) -> Result<u64, i64> {
        let (generation, _) = self.done(
            0x901,
            id,
            [0; 4],
            &[ROOT, AUTH, id, 183, 0, pc, 0, args[0], args[1], 256, 0, 0],
            0,
        )?;
        self.done(
            0x90c,
            id,
            [generation, THREAD + id, NOTIFY + id, 1 << id],
            &[],
            0,
        )?;
        Ok(generation)
    }
    pub fn reset(&mut self, id: u64, generation: u64) -> Result<(), i64> {
        if id < self.count && self.channels[id as usize].sleeper.is_some() {
            return Err(BUSY);
        }
        self.done(0x909, id, [generation, 0, 0, 0], &[], 0)?;
        Ok(())
    }
    pub fn gate(&mut self, action: u64, counter: u64) -> Result<(), i64> {
        self.done(
            0x322,
            0,
            [self.vm.oid, self.vm.gate, action, 0],
            &[],
            counter,
        )?;
        if action >= 3 {
            for i in 0..self.count as usize {
                if let Some((run, _, ticket)) = self.channels[i].sleeper {
                    if action == 3 {
                        // A pause wakes the original 0703 but must not steal
                        // the result before its runner is scheduled again.
                        self.post_wfi(run)?;
                    } else {
                        // Retirement destroys the outstanding exit. No
                        // continuation will run after this gate.
                        self.channels[i].notification.resume(ticket, 0, true)?;
                        self.channels[i].sleeper = None;
                    }
                }
            }
        }
        Ok(())
    }
    pub fn begin(&mut self, run: Run, now: u64) -> Result<u64, i64> {
        if run != self.runner(run.id, run.generation)? {
            return Err(DENIED);
        }
        match self.call(0x905, run.id, [run.generation, 0, 0, 0], &[], now)? {
            Outcome::Enter(intent, _) if run == intent => {
                self.decision = self.vm.decision;
                self.active = Some((run, now));
                Ok(self.vm.budget)
            }
            _ => Err(INVALID),
        }
    }
    pub fn settle(&mut self, run: Run, now: u64) -> Result<u64, i64> {
        let (owner, start) = self.active.ok_or(STALE)?;
        if owner != run {
            return Err(DENIED);
        }
        let elapsed = now.wrapping_sub(start);
        let charge = &mut self.charged[run.id as usize];
        *charge = charge.checked_add(elapsed).ok_or(EXHAUSTED)?;
        self.active = None;
        Ok(
            ((elapsed as u128 * 1_000_000_000) / self.host.frequency as u128).min(u64::MAX as u128)
                as u64,
        )
    }
    pub fn complete(&mut self, r: Run, exit: u64, action: u64, value: u64) -> Result<(), i64> {
        if self.runner(r.id, r.generation)? != r {
            return Err(DENIED);
        }
        if self.channels[r.id as usize].sleeper.is_some() {
            return Err(BUSY);
        }
        self.done(0x906, r.id, [exit, action, value, self.vm.version], &[], 0)?;
        Ok(())
    }
    pub fn blocked_runners(&self) -> u64 {
        self.channels.iter().filter(|c| c.sleeper.is_some()).count() as u64
    }

    /// Under the root lock, sample the local sequence first, register
    /// 090D and recheck its sequence before parking on the bound 0703 bit.
    pub fn park_wfi(&mut self, r: Run, exit: u64) -> Result<bool, i64> {
        if self.runner(r.id, r.generation)? != r {
            return Err(DENIED);
        }
        let i = r.id as usize;
        if self.channels[i].sleeper.is_some() {
            return Err(BUSY);
        }
        let h = NOTIFY + r.id;
        let observed = self.channels[i].notification.peek(&self.space, h)?.2;
        let (seq, causes) = self.wake(r, exit, 0, 0)?;
        if causes != 0 || self.wake(r, exit, seq, 1)? != (seq, 0) {
            return Ok(false);
        }
        match self.channels[i]
            .notification
            .wait(&self.space, h, observed, 1 << r.id, u64::MAX, 0)
        {
            Ok(crate::ipc::Wait::Sleeping(ticket)) => {
                self.channels[i].sleeper = Some((r, exit, ticket));
                Ok(true)
            }
            result => {
                self.wake(r, exit, 0, 2)?;
                result.map(|_| false)
            }
        }
    }

    /// Publish under the original grant and only then consume the VM
    /// notice. A short-lived level may have disappeared by this point.
    pub fn poll_wfi(&mut self, r: Run, exit: u64) -> Result<bool, i64> {
        if self.runner(r.id, r.generation)? != r {
            return Err(DENIED);
        }
        let i = r.id as usize;
        let (owner, saved, ticket) = self.channels[i].sleeper.ok_or(STALE)?;
        if owner != r || saved != exit {
            return Err(STALE);
        }
        let (_, causes) = self.wake(r, exit, 0, 0)?;
        self.post_wfi(r)?;
        let channel = &mut self.channels[i];
        let result = match channel.notification.resume(ticket, 0, false) {
            Err(AGAIN) if causes == 0 => return Ok(false),
            other => other?,
        };
        channel.sleeper = None;
        if result.0 != 0
            || result.1 != 1 << r.id
            || result.2 != channel.notification.peek(&self.space, NOTIFY + r.id)?.2
        {
            return Err(STALE);
        }
        Ok(true)
    }

    fn post_wfi(&mut self, r: Run) -> Result<(), i64> {
        let Some(binding) = self.vm.notice(r.id) else {
            return Ok(());
        };
        let h = NOTIFY + r.id;
        if binding.owner != r.caller
            || binding.mask != 1 << r.id
            || binding.notify_oid != self.space.lookup(h)?.oid
        {
            return Err(DENIED);
        }
        self.channels[r.id as usize].notification.signal(
            &self.space,
            h,
            binding.mask,
            binding.mask,
        )?;
        if self.vm.take_notice(r.id) != Some(binding) {
            return Err(STALE);
        }
        Ok(())
    }

    pub fn wake(
        &mut self,
        r: Run,
        exit: u64,
        observed: u64,
        action: u64,
    ) -> Result<(u64, u64), i64> {
        if self.runner(r.id, r.generation)? != r {
            return Err(DENIED);
        }
        self.done(0x90d, r.id, [r.generation, exit, observed, action], &[], 0)
    }
}

impl Domain {
    /// Only the serialized monitor may borrow the restricted access handle.
    /// The HAL pins the actual immutable stage-2 leaf for the entire call.
    pub fn transfer(
        &mut self,
        gpa: u64,
        write: bool,
        data: &mut [u8],
        pin: &mut dyn PinnedRam,
    ) -> Result<(), i64> {
        if self.active.is_some() || self.vm.state != State::Running {
            return Err(BUSY);
        }
        if !(1..=992).contains(&data.len()) {
            return Err(RANGE);
        }
        let leaf = pin.leaf();
        let op = if write { 0x324 } else { 0x323 };
        if write {
            super::invoke::header(&mut self.tx, op, data.len(), 1);
            self.tx[32..32 + data.len()].copy_from_slice(data);
        }
        let req = Request {
            number: INVOKE,
            handle: ACCESS,
            method: op as u64,
            args: [self.vm.oid, leaf.map_id, gpa, data.len() as u64],
        };
        let ctx = Context {
            caller: Caller {
                thread: 1,
                principal: 1,
                exec_gen: 1,
                direct: false,
            },
            host: self.host,
            authority_oid: self.authority,
            counter: 0,
            guest_root: self.vm.oid,
            binding: None,
            permit: None,
            ram: Some(pin),
        };
        match self
            .vm
            .invoke(&mut self.space, req, ctx, &self.tx, &mut self.rx)?
        {
            Outcome::Done(n, 0) if n == data.len() as u64 => {
                if !write {
                    data.copy_from_slice(&self.rx[32..32 + n as usize]);
                }
                Ok(())
            }
            _ => Err(INVALID),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn root_layout_retype_requires_the_exact_authority_and_reservation() {
        let mut s = Space::new(1);
        s.install(AUTH, 42, 4, DOMAIN, true).unwrap();
        s.install(RAM, 40, 1, Q | CREATE, true).unwrap();
        let mut p = Pool {
            offset: 0,
            authority: 42,
            oid: 1024,
        };
        let mut tx = [0; 1024];
        let shape = [3, ROOT_RIGHTS, 3, 12, 32, 1024, AUTH, 0];
        super::super::invoke::header(&mut tx, 0x101, 1, 64);
        super::super::invoke::put(&mut tx[32..], &shape);
        let mut r = Request {
            number: INVOKE,
            handle: RAM,
            method: 0x101,
            args: [0; 4],
        };
        assert_eq!(p.invoke(&mut s, r, &tx, ROOT), Err(INVALID));
        r.method |= 1 << 32;
        p.authority += 1;
        assert_eq!(p.invoke(&mut s, r, &tx, ROOT), Err(DENIED));
        p.authority -= 1;
        let (_, len) = p.invoke(&mut s, r, &tx, ROOT).unwrap();
        r.method += 1;
        r.args = [0, len - 4096, 0, 0];
        assert!(p.invoke(&mut s, r, &tx, ROOT).is_err());
        tx[8] = 2;
        assert_eq!(p.invoke(&mut s, r, &tx, ROOT), Err(RANGE));
        assert!(s.lookup(ROOT).is_err());
        r.args[1] = len;
        assert_eq!(p.invoke(&mut s, r, &tx, ROOT), Ok((ROOT, 1024)));
        assert_eq!(p.invoke(&mut s, r, &tx, ROOT), Err(BUSY));
        assert_eq!(p.offset, len);
        assert_eq!(
            layout(&s, RAM, 42, 0, [9, VCPU_RIGHTS, ROOT, 0, 0, 0, 0, 0]),
            Ok((4096, 16384))
        );
    }
}
