//! ABI 1 scheduling. One Cpu per logical processor, one Identity for the
//! lifetime of each configured Thread. Both are kernel objects, not handles.
//! The adapter serializes each Cpu separately with local interrupts masked.
//! No operation takes a global lock or needs mutable access to two CPUs.
//! Only validated HAL owners may supply Context, Pages or retirement proofs.
mod budget;
mod call;
mod control;
mod execute;
mod gateway;
mod inbox;
pub use call::Input;
pub use control::{CpuBarrier, Online};
pub use gateway::bind_record;
pub use inbox::Inbox;
mod migration;
mod ring;
#[cfg(test)]
mod tests;
use crate::{
    cspace::{AGAIN, BUSY, EXHAUSTED, NO_RESOURCE, REVOKED, STALE, Space},
    invoke::{DENIED, INVALID, RANGE, Reply, SIGNAL, TIMEOUT, WRONG_TYPE},
    ipc::Notification,
};
use budget::Account;
use core::sync::atomic::{
    AtomicU64,
    Ordering::{AcqRel, Acquire, Release},
};
pub use migration::{Destination, Handoff, Receipt, Rejected};
use ring::Ring;
pub use ring::{HEADER, Pages, Record, bytes};

pub type Result<T> = core::result::Result<T, i64>;
const RUN: u64 = 1 << 14;
const SCHED: u64 = 1 << 17;
const FRAME: u64 = 16 | 32 | 64 | 256;
const NONE: u64 = u64::MAX;
const MOVING: u64 = NONE - 1;

/// A trusted dispatch snapshot. boot_root is a checked bootstrap property,
/// not a value decoded from flags. admin requires a trusted first context.
/// The allowed mask belongs to notifyH.
pub struct Context<'s, const C: usize, const W: usize> {
    pub space: &'s mut Space<C>,
    pub target: u64,
    pub subject: u64,
    pub notification: &'s mut Notification<W>,
    pub allowed: u64,
    pub boot_root: bool,
    pub admin: bool,
}
fn right<const C: usize>(s: &Space<C>, h: u64, ty: u16, rights: u64) -> Result<u64> {
    let v = s.lookup(h)?;
    if v.ty != ty {
        return Err(WRONG_TYPE);
    }
    if v.rights & rights != rights {
        return Err(DENIED);
    }
    Ok(v.oid)
}
#[derive(Clone, Copy)]
struct Drain {
    subject: u64,
    key: (u64, u64),
}
impl Drain {
    fn new<const C: usize, const W: usize>(c: &mut Context<C, W>, oid: u64) -> Result<Self> {
        Ok(Self {
            subject: c.subject,
            key: c.space.reserve_drain(c.subject, oid)?,
        })
    }
    fn complete<const C: usize>(self, s: &mut Space<C>, oid: u64, r: Reply) -> Result<()> {
        s.settle_result(self.subject, oid, self.key, r)
    }
}

pub struct Identity {
    oid: u64,
    partition: u64,
    owner: AtomicU64,
    wakes: AtomicU64,
}
impl Identity {
    /// Construct once in the protected thread object. Do not recreate on move.
    pub const fn new(oid: u64, partition: u64) -> Self {
        assert!(oid != 0 && partition != 0);
        Self {
            oid,
            partition,
            owner: AtomicU64::new(NONE),
            wakes: AtomicU64::new(0),
        }
    }
    /// Routing hint only. A producer must recheck after posting since
    /// the owner can change without waiting for an ordinary IPI.
    pub fn owner(&self) -> Option<u32> {
        self.owner.load(Acquire).try_into().ok()
    }
    /// Publish remote wake facts before a coalescible kick. The receiving
    /// CPU rechecks the sequence even if a kick raced with handoff.
    pub fn post(&self) -> Result<u64> {
        self.wakes
            .try_update(Release, core::sync::atomic::Ordering::Relaxed, |v| {
                v.checked_add(1)
            })
            .map(|v| v + 1)
            .map_err(|_| EXHAUSTED)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Stopped = 1,
    Ready = 2,
    Permitted = 3,
    Running = 4,
    Blocked = 5,
    Fault = 6,
    Moving = 7,
    Exited = 9,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub state: State,
    pub seq: u64,
    pub exec_gen: u64,
    pub wakes: u64,
    pub consumed: u64,
}
struct Thread<'a> {
    key: &'a Identity,
    state: State,
    seq: u64,
    exec_gen: u64,
    consumed: u64,
    permit: Option<Permit>,
    last: Option<Record>,
}
#[derive(Clone, Copy)]
struct Permit {
    record: Record,
    order: u64,
    lease: u64,
    account: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Execution {
    pub oid: u64,
    pub exec_gen: u64,
    pub seq: u64,
    pub cpu: u32,
    pub cpu_epoch: u64,
    pub decision: u64,
    pub deadline: u64,
    pub started: u64,
}
impl Execution {
    pub fn deadline_ticks(&self, clock: crate::clock::ClockScale) -> u64 {
        clock.ticks_ceil(self.deadline)
    }
}
#[derive(Clone, Copy)]
pub enum Return {
    Preempt,
    Block,
    Stop,
    Exit(u64),
    Fault(u64),
}
struct Binding {
    instance: u64,
    subject: u64,
    handles: [u64; 6],
    leases: [u64; 6],
    mask: u64,
    rescue: u64,
    closing: Option<Drain>,
    isolated: bool,
}
const RIGHTS: [u64; 6] = [SCHED, FRAME, FRAME, 256, SIGNAL, RUN];

pub struct Cpu<'a, const N: usize, const T: usize, const B: usize> {
    online: bool,
    isolated: bool,
    change: Option<control::Change<'a>>,
    id: u32,
    cpu_epoch: u64,
    oid: u64,
    last_epoch: u64,
    now: u64,
    binding: Option<Binding>,
    ring: Option<Ring<'a, N>>,
    threads: [Option<Thread<'a>>; T],
    departed: [Option<(u64, u64)>; T],
    accounts: [Option<Account>; B],
    retired: [Option<budget::Spent>; B],
    first: Option<gateway::First>,
    last_budget: u64,
    active: Option<(Execution, usize)>,
    outgoing: usize,
}
impl<'a, const N: usize, const T: usize, const B: usize> Cpu<'a, N, T, B> {
    /// Only the verified online CPU owner constructs this record.
    pub const fn new(id: u32, cpu_epoch: u64, sched_oid: u64) -> Self {
        assert!(
            cpu_epoch > 0
                && sched_oid > 0
                && T > 0
                && B > 0
                && N >= 16
                && N <= 4096
                && N.is_power_of_two()
        );
        Self {
            online: true,
            isolated: false,
            change: None,
            id,
            cpu_epoch,
            oid: sched_oid,
            last_epoch: 0,
            now: 0,
            binding: None,
            ring: None,
            threads: [const { None }; T],
            departed: [None; T],
            accounts: [None; B],
            retired: [None; B],
            first: None,
            last_budget: 0,
            active: None,
            outgoing: 0,
        }
    }
    fn time(&mut self, now: u64) -> Result<()> {
        if now < self.now {
            return Err(STALE);
        }
        self.now = now;
        Ok(())
    }
    fn index(&self, oid: u64) -> Result<usize> {
        self.threads
            .iter()
            .position(|t| t.as_ref().is_some_and(|t| t.key.oid == oid))
            .ok_or(DENIED)
    }
    fn vacancy(&self, oid: u64) -> Result<usize> {
        if self.index(oid).is_ok() || self.departed.iter().flatten().any(|v| v.0 == oid) {
            return Err(BUSY);
        }
        self.threads
            .iter()
            .zip(self.departed.iter())
            .position(|(t, m)| t.is_none() && m.is_none())
            .ok_or(NO_RESOURCE)
    }
    /// Called at successful Configure. Never used to import a running task.
    pub fn attach(&mut self, key: &'a Identity, exec_gen: u64, seq: u64) -> Result<()> {
        self.runnable()?;
        if seq == 0 || exec_gen == 0 {
            return Err(INVALID);
        }
        let i = self.vacancy(key.oid)?;
        let slot = &mut self.threads[i];
        key.owner
            .compare_exchange(NONE, u64::from(self.id), AcqRel, Acquire)
            .map_err(|_| BUSY)?;
        *slot = Some(Thread {
            key,
            state: State::Stopped,
            seq,
            exec_gen,
            consumed: 0,
            permit: None,
            last: None,
        });
        Ok(())
    }
    pub fn snapshot(&self, oid: u64) -> Result<Snapshot> {
        let t = self.threads[self.index(oid)?].as_ref().unwrap();
        Ok(Snapshot {
            state: t.state,
            seq: t.seq,
            exec_gen: t.exec_gen,
            wakes: t.key.wakes.load(Acquire),
            consumed: t.consumed,
        })
    }
    fn target<const C: usize, const W: usize>(&self, c: &Context<C, W>) -> Result<()> {
        if c.subject == 0 || right(c.space, c.target, 4, SCHED)? != self.oid {
            return Err(DENIED);
        }
        Ok(())
    }
    fn owner<const C: usize, const W: usize>(&self, c: &Context<C, W>) -> Result<()> {
        let b = self.binding.as_ref().ok_or(STALE)?;
        if c.space.identity() != b.instance || c.subject != b.subject {
            return Err(DENIED);
        }
        Ok(())
    }
    fn executor<const C: usize, const W: usize>(&self, c: &Context<C, W>) -> Result<()> {
        if self.binding.is_some() {
            return self.owner(c);
        }
        if self
            .accounts
            .iter()
            .flatten()
            .filter_map(|a| a.external)
            .any(|x| x.instance == c.space.identity() && x.subject == c.subject)
        {
            Ok(())
        } else {
            Err(STALE)
        }
    }
    fn live<const C: usize>(&self, s: &Space<C>) -> Result<()> {
        let b = self.binding.as_ref().ok_or(STALE)?;
        if s.identity() != b.instance {
            return Err(DENIED);
        }
        if b.isolated || b.closing.is_some() {
            return Err(REVOKED);
        }
        for (h, r) in b.handles.iter().zip(RIGHTS) {
            if s.lookup(*h)?.rights & r != r {
                return Err(REVOKED);
            }
        }
        Ok(())
    }
    fn authorize<const C: usize, const W: usize>(&self, c: &Context<C, W>) -> Result<()> {
        self.target(c)?;
        self.owner(c)?;
        self.live(c.space)
    }

    /// ABI 0410. The pages are already pinned privately; the HAL may publish
    /// their policy mappings only on success. Leases survive handle closure.
    pub fn bind<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        pages: Pages<'a>,
        input: [u64; 12],
        now: u64,
    ) -> Result<(u64, u64)> {
        self.target(c)?;
        self.runnable()?;
        if self.binding.is_some() {
            return Err(BUSY);
        }
        let [dec, ev, as_h, dva, eva, k, notify, mask, rescue, q, p, z] = input;
        if k != u64::from(N.trailing_zeros()) || z != 0 || q == 0 || q > p {
            return Err(INVALID);
        }
        if right(c.space, dec, 2, FRAME)? != pages.frames[0]
            || right(c.space, ev, 2, FRAME)? != pages.frames[1]
            || right(c.space, as_h, 3, 256)? != pages.address
        {
            return Err(DENIED);
        }
        let size = pages.validate(N, [dva, eva])?;
        c.notification
            .check_signal(c.space, notify, c.allowed, mask)?;
        let oid = right(c.space, rescue, 5, RUN)?;
        let i = self.index(oid)?;
        let t = self.threads[i].as_ref().unwrap();
        if matches!(t.state, State::Moving | State::Exited) {
            return Err(BUSY);
        }
        let partition = t.key.partition;
        let epoch = self.last_epoch.checked_add(1).ok_or(EXHAUSTED)?;
        let borrowed = if let Some(f) = self.first {
            if !c.boot_root || !c.admin || c.subject != 1 || f.instance != c.space.identity() {
                return Err(DENIED);
            }
            if oid == f.oid && (q, p) != (f.quantum, f.period) {
                return Err(INVALID);
            }
            oid == f.oid
        } else {
            false
        };
        let existing = self
            .accounts
            .iter()
            .flatten()
            .find(|a| a.rescue == oid)
            .copied();
        if existing.is_some_and(|a| a.period != p || a.quantum != q) {
            return Err(INVALID);
        }
        self.time(now)?;
        let instance = c.space.ensure_instance()?;
        if self
            .accounts
            .iter()
            .flatten()
            .filter_map(|a| a.external)
            .any(|x| x.instance != instance || x.subject != c.subject)
        {
            return Err(DENIED);
        }
        if let Some(a) = existing {
            a.check_reserve(c.space)?
        }
        let handles = [c.target, dec, ev, as_h, notify, rescue];
        let mut leases = [0; 6];
        for i in 0..6 {
            match c.space.admit(handles[i], RIGHTS[i]) {
                Ok(id) => leases[i] = id,
                Err(e) => {
                    for &l in &leases[..i] {
                        c.space.complete(l)?
                    }
                    return Err(e);
                }
            }
        }
        if !borrowed
            && existing.is_none()
            && let Err(e) = self.create(now, [q, p, partition, 0], oid, None)
        {
            for l in leases {
                c.space.complete(l)?
            }
            return Err(e);
        }
        self.last_epoch = epoch;
        self.binding = Some(Binding {
            instance,
            subject: c.subject,
            handles,
            leases,
            mask,
            rescue: oid,
            closing: None,
            isolated: false,
        });
        self.ring = Some(Ring::new(pages, self.id, epoch, self.cpu_epoch, size));
        self.flush_latest();
        self.notify(c);
        Ok((epoch, size))
    }
    fn emit<const C: usize, const W: usize>(&mut self, c: &mut Context<C, W>, r: Record) {
        self.ring.as_mut().unwrap().emit(r);
        self.notify(c);
    }
    fn notify<const C: usize, const W: usize>(&mut self, c: &mut Context<C, W>) {
        let Some(b) = self.binding.as_ref() else {
            return;
        };
        let ring = self.ring.as_mut().unwrap();
        if !b.isolated
            && ring.signal
            && c.notification
                .signal(c.space, b.handles[4], c.allowed, b.mask)
                .is_ok()
        {
            ring.signal = false
        }
    }
    pub fn notification_due(&self) -> bool {
        self.ring.as_ref().is_some_and(|r| r.signal)
    }
    /// ABI 0413. The pending queue precedes coalesced state records.
    pub fn acknowledge<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        epoch: u64,
        ack: u64,
    ) -> Result<(u64, u64)> {
        self.authorize(c)?;
        let ring = self.ring.as_mut().unwrap();
        if ring.epoch != epoch {
            return Err(STALE);
        }
        ring.ack(ack)?;
        self.flush_latest();
        self.notify(c);
        Ok((ack, self.ring.as_ref().unwrap().tail()))
    }
}

/// The protected adapter must prove the strategy can no longer access either
/// mapping (including stale translations and readers). For forced revocation
/// it must also retain all unconsumed events under trusted custody. Returning
/// AGAIN retains pins. An uncertain result isolates the frames indefinitely.
pub trait Retire {
    fn retire(&mut self, cpu: u32, epoch: u64, log: &Retained<'_>) -> Result<()>;
}
pub struct Retained<'a> {
    pub events: &'a [AtomicU64],
    pub latest: &'a [Option<Record>],
    pending: &'a [Record],
    start: usize,
    len: usize,
}
impl Retained<'_> {
    pub fn unpublished(&self) -> impl Iterator<Item = &Record> {
        (0..self.len).map(move |i| &self.pending[(self.start + i) % self.pending.len()])
    }
}
impl<const N: usize, const T: usize, const B: usize> Cpu<'_, N, T, B> {
    /// ABI 0415. fallback is a protected platform fact, never a syscall argument.
    pub fn unbind<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        epoch: u64,
        fallback: bool,
    ) -> Result<u64> {
        self.authorize(c)?;
        let ring = self.ring.as_ref().unwrap();
        if ring.epoch != epoch {
            return Err(STALE);
        }
        if self.change.is_some()
            || self.isolated
            || (!fallback && self.online)
            || self.active.is_some()
            || self.outgoing != 0
            || !ring.empty()
            || self.accounts.iter().flatten().any(|a| a.rescue == 0)
        {
            return Err(BUSY);
        }
        let d = Drain::new(c, self.oid)?;
        self.binding.as_mut().unwrap().closing = Some(d);
        Ok(d.key.1)
    }
    /// Also drives an existing Revoke/Restrict without requiring another
    /// reservation. A running token must first be reclaimed by its owner.
    pub fn retire_window<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        now: u64,
        hal: &mut impl Retire,
    ) -> Result<()> {
        self.owner(c)?;
        if self.live(c.space).is_ok() {
            return Err(BUSY);
        }
        if self.isolated {
            return Err(-21);
        }
        if self.change.is_some() || self.outgoing != 0 || self.active.is_some() {
            return Err(AGAIN);
        }
        self.poll(c, now)?;
        let b = self.binding.as_ref().unwrap();
        if b.isolated {
            return Err(-21);
        }
        let rescue = b.rescue;
        let ring = self.ring.as_ref().unwrap();
        if ring.permits != 0 {
            return Err(AGAIN);
        }
        for a in self.accounts.iter_mut().flatten() {
            a.advance(now)?;
            if a.debt != 0 && (a.rescue == 0 || a.external.is_none()) {
                return Err(AGAIN);
            }
        }
        let latest = self
            .threads
            .each_ref()
            .map(|t| t.as_ref().and_then(|t| t.last));
        match hal.retire(self.id, ring.epoch, &ring.retained(&latest)) {
            Ok(()) => {}
            Err(AGAIN) => return Err(AGAIN),
            Err(_) => {
                let b = self.binding.as_mut().unwrap();
                b.isolated = true;
                if let Some(d) = b.closing.take() {
                    d.complete(c.space, self.oid, Reply::error(-21))?
                }
                return Err(-21);
            }
        }
        ring.invalidate();
        // Remove leaves before parents, preserving the part of every root
        // already spent even if the strategy immediately binds a fresh window.
        while let Some(i) = self.accounts.iter().position(|s| {
            s.is_some_and(|a| {
                a.children == 0 && (a.rescue == 0 || a.rescue == rescue && a.external.is_none())
            })
        }) {
            let d = self.accounts[i].unwrap().closing;
            self.release_account(i)?;
            if let Some(d) = d {
                d.complete(c.space, self.oid, Reply(0, 0, 0))?
            }
        }
        for t in self.threads.iter_mut().flatten() {
            t.last = None
        }
        let b = self.binding.take().unwrap();
        for l in b.leases {
            c.space.complete(l)?
        }
        if let Some(d) = b.closing {
            d.complete(c.space, self.oid, Reply(0, 0, 0))?
        }
        self.ring = None;
        Ok(())
    }
}
