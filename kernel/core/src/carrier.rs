//! Trusted carriers (§9.4). Only protected object storage owns a Carrier.
//! Serialize the record and its Host transaction together, including revocation.
//! The wire input never supplies the caller, execution proofs or management root.
use crate::{
    boot::BootInfo,
    cspace::{AGAIN, BUSY, EXHAUSTED, STALE, Space, View},
    invoke::{ADMIN, DENIED, INVALID, RANGE, SPACE, WRONG_TYPE},
};

pub mod call;
pub mod external;
pub mod user_module;
mod hosted;
pub use hosted::{Hosted, HostedAccess, HostedConfig, Resident};
pub mod dispatch;
pub mod reserve;
pub mod shared;
pub mod wait;
pub mod watch;

const Q: u64 = 1;
const CTL: u64 = 16;
const RW: u64 = CTL | 32 | 64 | 256;
const RX: u64 = CTL | 32 | 128 | 256;
const CREATE: u64 = 512;
const SIGNAL: u64 = 4096;
const WAIT: u64 = 8192;
const RUN: u64 = 16384;
const BIND: u64 = 32768;
const BAD_ABI: i64 = -18;
const QUARANTINED: i64 = -21;
type Result<T> = core::result::Result<T, i64>;
type Control = [u8; 1024];

fn word(bytes: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap())
}
fn write(bytes: &mut [u8], words: &[u64]) {
    for (slot, value) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(words) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
}
fn output(out: &mut Control, op: u64, words: &[u64]) {
    out.fill(0);
    write(
        out,
        &[
            0x1_31434947,
            op | ((32 + 8 * words.len() as u64) << 32) | (1 << 48),
        ],
    );
    write(&mut out[32..], words);
}

fn config(c: &Control) -> Result<[u64; 13]> {
    if word(c, 0) != 0x1_31434947 || word(c, 1) != 0x0001_00a0_0000_040a {
        return Err(BAD_ABI);
    }
    if word(c, 3) != 0 || c[136..].iter().any(|&b| b != 0) {
        return Err(INVALID);
    }
    Ok(core::array::from_fn(|i| word(c, 4 + i)))
}

fn require<const N: usize>(s: &Space<N>, h: u64, ty: u16, rights: u64) -> Result<View> {
    let v = s.lookup(h)?;
    if v.ty != ty {
        return Err(WRONG_TYPE);
    }
    if v.rights & rights != rights {
        return Err(DENIED);
    }
    Ok(v)
}

/// Captured by the trusted entry adapter. first_root requires both the boot
/// space instance and the unforgeable bootstrap attribute on ADMIN.
pub struct Caller<'a, const N: usize> {
    pub space: &'a Space<N>,
    pub space_oid: u64,
    pub principal: u64,
    pub first_root: bool,
}
impl<const N: usize> Caller<'_, N> {
    fn first(&self) -> bool {
        self.first_root
            && self.principal == 1
            && self.space_oid == SPACE
            && self.space.partition() == 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub base: u64,
    pub end: u64,
    pub source: Option<View>,
}
impl Region {
    fn new(base: u64, len: u64, page: u64, source: Option<View>) -> Result<Self> {
        if base == 0 || len == 0 || (base | len) & (page - 1) != 0 {
            return Err(RANGE);
        }
        Ok(Self {
            base,
            end: base.checked_add(len).ok_or(RANGE)?,
            source,
        })
    }
    fn contains(self, va: u64) -> bool {
        (self.base..self.end).contains(&va)
    }
}

// Snapshot of the validated boot geometry. Keep the RX range check tied
// to the original, immutable CoreImage memory map.
trait Image {
    fn executable(&self, va: u64) -> bool;
}
impl Image for BootInfo<'_> {
    fn executable(&self, va: u64) -> bool {
        self.memory().any(|r| {
            r.kind == crate::boot::IMAGE && r.flags & 7 == 5 && va >= r.va && va - r.va < r.bytes
        })
    }
}
struct Layout<'a> {
    image: &'a dyn Image,
    order: u32,
    page_shift: u8,
    machine: u16,
    window_bytes: u64,
    features: u64,
    nonce: u64,
    cpu_count: u64,
    clock_hz: u64,
    va_bits: u8,
    pa_bits: u8,
    image_va: u64,
    page: u64,
}
impl<'a> Layout<'a> {
    fn from_boot(b: &'a BootInfo<'a>) -> Self {
        Self {
            image: b,
            order: b.order(),
            page_shift: b.page_shift(),
            machine: b.machine(),
            window_bytes: b.window_bytes(),
            features: b.features(),
            nonce: b.nonce(),
            cpu_count: b.cpu_count(),
            clock_hz: b.clock_hz(),
            va_bits: b.va_bits(),
            pa_bits: b.pa_bits(),
            image_va: b.image_va(),
            page: b.page(),
        }
    }
}

#[derive(Clone)]
pub struct Binding {
    pub thread: View,
    pub space: View,
    pub notify: View,
    pub cpu: u64,
    pub tx: Region,
    pub rx: Region,
    pub stack: Region,
    pub code: Option<Region>,
    pub ro: Option<Region>,
    pub data: Option<Region>,
    pub pc: u64,
    pub tls: u64,
}
impl Binding {
    fn validate(&self) -> Result<()> {
        if self.stack.end - self.stack.base < 16384 || self.stack.end % 16 != 0 {
            return Err(RANGE);
        }
        if self.tls != 0 && !self.data.is_some_and(|d| d.contains(self.tls)) {
            return Err(RANGE);
        }
        if self.code.is_some_and(|c| !c.contains(self.pc)) {
            return Err(RANGE);
        }
        let regions = [
            Some(self.tx),
            Some(self.rx),
            Some(self.stack),
            self.data,
            self.code,
            self.ro,
        ];
        for (i, r) in regions.iter().enumerate() {
            if let Some(a) = r {
                for b in regions[..i].iter().flatten() {
                    if a.base < b.end && b.base < a.end
                        || a.source
                            .is_some_and(|v| Some(v.oid) == b.source.map(|v| v.oid))
                    {
                        return Err(BUSY);
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct Identity {
    pub principal: u64,
    pub partition: u64,
    pub thread_h: u64,
    pub space_h: u64,
    pub notify_h: u64,
    pub invoke_va: u64,
}

#[derive(Clone, Copy)]
pub struct Entry {
    pub pc: u64,
    pub sp: u64,
    pub tls: u64,
    pub args: [u64; 4],
}
impl Binding {
    /// Populate reserved private RX storage before publication. Host initializes
    /// TX to zero and installs these exact three grants in the same commit.
    pub fn initialize(&self, b: &BootInfo<'_>, id: Identity, rx: &mut [u8]) -> Result<Entry> {
        if rx.len() as u64 != b.window_bytes() || self.rx.end - self.rx.base != b.window_bytes() {
            return Err(RANGE);
        }
        rx.fill(0);
        self.initialize_header(&Layout::from_boot(b), id, &mut rx[..384])
    }
    fn initialize_header(&self, b: &Layout<'_>, id: Identity, rx: &mut [u8]) -> Result<Entry> {
        let grants = self.grants(id);
        for (i, (h, _, _, _)) in grants.iter().enumerate() {
            if *h == 0 || grants[..i].iter().any(|g| g.0 == *h) {
                return Err(INVALID);
            }
        }
        if id.partition == 0 || id.principal <= 1 || id.invoke_va == 0 {
            return Err(DENIED);
        }
        write(
            rx,
            &[
                0x1_31525147,
                256 | (u64::from(b.order) << 32)
                    | (u64::from(b.page_shift) << 40)
                    | (u64::from(b.machine) << 48),
                b.window_bytes,
                1,
                b.features,
                self.tx.base,
                self.rx.base,
                id.notify_h,
                0,
                0,
                self.cpu,
            ],
        );
        write(&mut rx[192..], &[1]);
        write(
            &mut rx[256..],
            &[
                0x1_31545347,
                id.thread_h,
                id.space_h,
                0,
                id.notify_h,
                0,
                id.partition,
                id.principal,
                b.nonce,
                0,
                b.cpu_count,
                b.clock_hz,
                b.features,
                b.va_bits.into(),
                b.pa_bits.into(),
                id.invoke_va,
            ],
        );
        Ok(Entry {
            pc: self.pc,
            sp: self.stack.end,
            tls: self.tls,
            args: [id.thread_h, id.space_h, self.tx.base, self.rx.base],
        })
    }
    pub fn grants(&self, id: Identity) -> [(u64, u64, u16, u64); 3] {
        [
            (id.thread_h, self.thread.oid, 5, Q | WAIT | SIGNAL),
            (id.space_h, self.space.oid, 4, Q),
            (id.notify_h, self.notify.oid, 7, Q | WAIT),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instance {
    pub oid: u64,
    pub seq: u64,
    pub generation: u64,
    pub cpu: u64,
}

/// Protected backend, never implemented by a service. All fallible publication
/// operations must be atomic. An error retains the previous ownership.
pub trait Host {
    /// Length of a live, ordinary RAM frame, checked against the grant.
    fn ram(&self, grant: View) -> Result<u64>;
    /// Reserve a unique principal and local slots, pin branches, enforce
    /// service-only space, online compatible CPU, executable range/alignment,
    /// initialized TLS, private zeroed stack, supervisor ranges and alias rules.
    /// Share only identical code/data mappings. Synchronize instructions and
    /// install Binding::initialize and grants before publishing. Roll back on error.
    fn bind(&mut self, b: &Binding, id: Identity) -> Result<()>;
    /// Preview reserved names without making any change to ownership.
    fn identity(&self, b: &Binding) -> Result<Identity>;
    /// Resolve the existing local restricted Q/MAP reference under the
    /// registered identity. Return AGAIN if absent and REVOKED while draining.
    fn window(&self, space: u64, id: Identity) -> Result<(u64, u64, [u64; 12])>;
    /// Recheck dependencies and publish the scheduler event.
    fn ready(&mut self, next: Instance) -> Result<()>;
    /// Consume a scheduler decision for this exact instance and reserve CPU.
    fn permit(&mut self, current: Instance) -> Result<core::num::NonZeroU64>;
    /// Revalidate permit and prepare initial clean privileged state or saved
    /// context. Transfer control only after the running state is committed.
    fn activate(&mut self, current: Instance, initial: bool) -> Result<()>;
    /// Block late execution and interrupt the owner if needed.
    fn fence(&mut self, old: Instance, exit: Option<u64>);
    /// Confirm off-stack on every CPU, context saved for Stop and permit settled.
    fn quiesce(&mut self, old: Instance) -> Result<()>;
    /// Drop binding only after invalidation and drain. Retain shared mappings
    /// through their final reference. AGAIN retries; uncertain safety quarantines.
    fn drain(&mut self, old: Instance) -> Result<()>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum State {
    New = 0,
    Stopped = 1,
    Ready = 2,
    Permitted = 3,
    Running = 4,
    Blocked = 5,
    Exiting = 8,
    Exited = 9,
}

struct Pending {
    old: Instance,
    exit: bool,
    off_stack: bool,
    isolated: bool,
}

pub struct Carrier {
    current: Instance,
    root_branch: u64,
    state: State,
    owner: Option<(u64, Identity)>,
    stop: u64,
    first_ready: bool,
    initial: bool,
    remaining: u64,
    pending: Option<Pending>,
}

impl Carrier {
    /// Called once by Retype for a fresh Thread management root.
    pub fn new(root: View) -> Result<Self> {
        if root.ty != 5 || root.oid <= 1 || root.branch == 0 {
            return Err(DENIED);
        }
        Ok(Self {
            current: Instance {
                oid: root.oid,
                seq: 1,
                generation: 1,
                cpu: u64::MAX,
            },
            root_branch: root.branch,
            state: State::New,
            owner: None,
            stop: 0,
            first_ready: true,
            initial: true,
            remaining: 0,
            pending: None,
        })
    }
    /// Dispatch must consult this guard before exposing any user-only
    /// context method (0520, 0529, 052B through 052D). The label survives exit.
    pub fn allow_user_context(&self) -> Result<()> {
        if self.state == State::New {
            Ok(())
        } else {
            Err(DENIED)
        }
    }
    pub fn instance(&self) -> Instance {
        self.current
    }
    fn check(&self, seq: u64) -> Result<()> {
        if self.current.seq != seq {
            return Err(STALE);
        }
        if self.pending.is_some() {
            return Err(BUSY);
        }
        Ok(())
    }
    fn thread<const N: usize>(&self, c: &Caller<N>, h: u64, rights: u64) -> Result<View> {
        let v = require(c.space, h, 5, rights)?;
        if v.oid != self.current.oid {
            return Err(DENIED);
        }
        Ok(v)
    }
    /// §040A. Dispatch validates the invocation number and method flags.
    pub fn register<const N: usize>(
        &mut self,
        c: &Caller<N>,
        admin: u64,
        p: [u64; 4],
        input: &Control,
        boot: &BootInfo<'_>,
        host: &mut impl Host,
    ) -> Result<(u64, u64)> {
        let layout = Layout::from_boot(boot);
        self.register_checked(c, admin, p, input, &layout, host)
    }

    fn register_checked<const N: usize>(
        &mut self,
        c: &Caller<N>,
        admin: u64,
        p: [u64; 4],
        input: &Control,
        boot: &Layout<'_>,
        host: &mut impl Host,
    ) -> Result<(u64, u64)> {
        if !c.first() || admin != ADMIN || require(c.space, admin, 4, CTL | BIND)?.oid != SPACE {
            return Err(DENIED);
        }
        let thread = self.thread(c, p[0], CTL | BIND)?;
        if thread.branch != self.root_branch {
            return Err(DENIED);
        }
        self.check(p[1])?;
        if self.state != State::New || (p[2] == 0) != (p[3] == 0) {
            return Err(INVALID);
        }
        if p[2] != 0 && boot.features & (1 << 10) == 0 {
            return Err(crate::invoke::UNSUPPORTED);
        }
        let [s, n, tx, rx, ch, cv, off, dh, dv, tls, sh, sv, cpu] = config(input)?;
        let space = require(c.space, s, 4, Q | CREATE | BIND)?;
        if space.oid == SPACE {
            return Err(DENIED);
        }
        let notify = require(c.space, n, 7, Q | WAIT | SIGNAL | BIND)?;
        let page = boot.page;
        let frame = |h, va, mask| {
            let v = require(c.space, h, 2, mask)?;
            Region::new(va, host.ram(v)?, page, Some(v))
        };
        if ch == 0 && cv != 0 || dh == 0 && dv != 0 {
            return Err(INVALID);
        }
        let ro = if p[2] == 0 {
            None
        } else {
            let r = frame(p[2], p[3], CTL | 32 | 256)?;
            if r.source.is_none_or(|v| v.rights & (64 | 128) != 0) {
                return Err(DENIED);
            }
            if r.base < (u64::MAX << (boot.va_bits - 1)) {
                return Err(RANGE);
            }
            Some(r)
        };
        let code = if ch == 0 {
            None
        } else {
            Some(frame(ch, cv, RX)?)
        };
        let data = if dh == 0 {
            None
        } else {
            Some(frame(dh, dv, RW)?)
        };
        let pc = if ch == 0 { boot.image_va } else { cv }
            .checked_add(off)
            .ok_or(RANGE)?;
        if cpu >= boot.cpu_count {
            return Err(RANGE);
        }
        let b = Binding {
            thread,
            space,
            notify,
            cpu,
            tx: Region::new(tx, boot.window_bytes, page, None)?,
            rx: Region::new(rx, boot.window_bytes, page, None)?,
            stack: frame(sh, sv, RW)?,
            code,
            ro,
            data,
            pc,
            tls,
        };
        b.validate()?;
        let align = match boot.machine {
            62 => 1,
            243 => 2,
            _ => 4,
        };
        if pc % align != 0 || (ch == 0 && !boot.image.executable(pc)) {
            return Err(RANGE);
        }
        let id = host.identity(&b)?;
        if id.principal <= 1
            || id.partition == 0
            || !boot.image.executable(id.invoke_va)
            || id.invoke_va % align != 0
        {
            return Err(DENIED);
        }
        let handles = [id.thread_h, id.space_h, id.notify_h];
        if handles
            .iter()
            .enumerate()
            .any(|(i, h)| *h == 0 || handles[..i].contains(h))
        {
            return Err(INVALID);
        }
        host.bind(&b, id)?;
        self.owner = Some((space.oid, id));
        self.current.cpu = cpu;
        self.current.seq += 1;
        self.stop = 1;
        self.state = State::Stopped;
        Ok((self.current.seq, 1))
    }

    pub fn window_info<const N: usize>(
        &self,
        c: &Caller<N>,
        h: u64,
        host: &impl Host,
        out: &mut Control,
    ) -> Result<(u64, u64)> {
        let (space, id) = self.owner.ok_or(DENIED)?;
        if self.state != State::Running
            || self.pending.is_some()
            || c.principal != id.principal
            || c.space_oid != space
            || h != id.space_h
            || require(c.space, h, 4, Q)?.oid != space
        {
            return Err(DENIED);
        }
        let (local, window, spec) = host.window(space, id)?;
        require(c.space, local, 3, Q | 256)?;
        output(out, 0x40c, &spec);
        Ok((local, window))
    }
    pub fn query<const N: usize>(
        &self,
        c: &Caller<N>,
        h: u64,
        event_seq: u64,
        out: &mut Control,
    ) -> Result<(u64, u64)> {
        self.thread(c, h, Q)?;
        let i = self.current;
        let stop = if self.state == State::Stopped {
            self.stop
        } else {
            0
        };
        output(
            out,
            0x521,
            &[
                i.oid,
                self.state as u64,
                i.seq,
                i.generation,
                i.cpu,
                stop,
                self.remaining,
                event_seq,
            ],
        );
        Ok((self.state as u64, i.seq))
    }
    pub fn ready<const N: usize>(
        &mut self,
        c: &Caller<N>,
        h: u64,
        seq: u64,
        host: &mut impl Host,
    ) -> Result<u64> {
        self.thread(c, h, RUN)?;
        if self.first_ready && !c.first() {
            return Err(DENIED);
        }
        self.check(seq)?;
        if self.state == State::Blocked {
            return Err(BUSY);
        }
        if self.state != State::Stopped {
            return Err(INVALID);
        }
        // Leave room for permit, execution, stop, exit and retirement.
        seq.checked_add(6).ok_or(EXHAUSTED)?;
        let next = Instance {
            seq: seq + 1,
            ..self.current
        };
        host.ready(next)?;
        self.current = next;
        self.first_ready = false;
        self.state = State::Ready;
        Ok(next.seq)
    }
    fn execution(&self, i: Instance, state: State) -> Result<()> {
        if i != self.current || self.state != state || self.pending.is_some() {
            return Err(STALE);
        }
        Ok(())
    }
    pub fn permit(&mut self, i: Instance, host: &mut impl Host) -> Result<Instance> {
        self.execution(i, State::Ready)?;
        self.remaining = host.permit(i)?.get();
        self.current.seq += 1;
        self.state = State::Permitted;
        Ok(self.current)
    }
    pub fn activate(&mut self, i: Instance, host: &mut impl Host) -> Result<Instance> {
        self.execution(i, State::Permitted)?;
        host.activate(i, self.initial)?;
        self.initial = false;
        self.current.seq += 1;
        self.state = State::Running;
        Ok(self.current)
    }
    /// External dispatcher reserves an owner-bound ticket before admission,
    /// stores the returned instance privately and reports PENDING.
    pub fn stop<const N: usize>(
        &mut self,
        c: &Caller<N>,
        h: u64,
        seq: u64,
        host: &mut impl Host,
    ) -> Result<Instance> {
        self.thread(c, h, CTL)?;
        self.check(seq)?;
        if !matches!(self.state, State::Ready | State::Permitted | State::Running) {
            return Err(INVALID);
        }
        self.fence(None, host)
    }
    pub fn exit<const N: usize>(
        &mut self,
        c: &Caller<N>,
        h: u64,
        code: u64,
        host: &mut impl Host,
    ) -> Result<Instance> {
        if self.owner.is_some_and(|(s, id)| {
            s == c.space_oid && id.principal == c.principal && h == id.thread_h
        }) && self.state == State::Running
        {
            self.thread(c, h, Q)?;
        } else {
            self.thread(c, h, CTL)?;
        }
        self.fence(Some(code), host)
    }
    /// Called by protected revocation, independently of closed handles.
    pub fn revoke(&mut self, host: &mut impl Host) -> Result<Instance> {
        self.fence(Some(0), host)
    }
    fn fence(&mut self, exit: Option<u64>, host: &mut impl Host) -> Result<Instance> {
        self.check(self.current.seq)?;
        if matches!(self.state, State::New | State::Exiting | State::Exited) {
            return Err(INVALID);
        }
        let old = self.current;
        self.pending = Some(Pending {
            old,
            exit: exit.is_some(),
            off_stack: false,
            isolated: false,
        });
        if exit.is_some() {
            self.current.generation += 1;
            self.current.seq += 1;
            self.state = State::Exiting;
        }
        host.fence(old, exit);
        Ok(old)
    }
    /// Protected worker only. Polling never constitutes an acknowledgement.
    pub fn progress(&mut self, old: Instance, host: &mut impl Host) -> Result<(u64, u64)> {
        let p = self
            .pending
            .as_mut()
            .filter(|p| p.old == old)
            .ok_or(STALE)?;
        if p.isolated {
            return Err(QUARANTINED);
        }
        let mut poll = || -> Result<()> {
            if !p.off_stack {
                host.quiesce(old)?;
                p.off_stack = true;
                self.remaining = 0;
            }
            if p.exit {
                host.drain(old)?
            }
            Ok(())
        };
        if let Err(e) = poll() {
            if e == AGAIN || e == BUSY {
                return Err(AGAIN);
            }
            p.isolated = true;
            return Err(QUARANTINED);
        }
        self.current.seq += 1;
        let result = if p.exit {
            self.state = State::Exited;
            self.current.cpu = u64::MAX;
            self.owner = None;
            (0, 0)
        } else {
            self.state = State::Stopped;
            self.stop += 1;
            (self.current.seq, self.stop)
        };
        self.pending = None;
        Ok(result)
    }
}

mod checks;
pub use checks::exercise;
