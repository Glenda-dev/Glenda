//! One protected record per independently isolatable kind-5 device group.
//! Serialize operations with the supplying CSpace, map owner, notification
//! and hardware fault path. No allocation or device-selected kernel pointers.
//!
//! Host integration
//!
//! - A trusted object directory owns one [Group] per complete isolation
//!   group. Route methods 0430–0436 by the hardware grant OID, and 0314
//!   by the protected authority of the selected address space. This module
//!   does not add entries to the production boot directory.
//! - The caller supplies validated access to a thread's private control
//!   output. Only successful FaultNext writes its first 80 bytes. Park a
//!   [Wait::Sleeping] result, then use [Group::resume] on wake or deadline.
//!   Schedule wakeups after [Group::record] or retirement under the same
//!   synchronization boundary. Fault reports are published before signaling.
//! - Stop, detach and independent reset reserve CSpace tickets. Poll
//!   [Group::progress] until settled, then use the ordinary subject-bound
//!   [Space::finish_reply]. The stop barrier does not release the binding.
//! - On rights loss, conflicting map edits, loan return or device removal,
//!   close conflicting admission and drive [Group::reap] to completion
//!   before releasing pages. AGAIN retains ownership. QUARANTINED pins
//!   the binding indefinitely. Never treat DmaSync as a stop barrier.
//! - Queue capacity F covers all new, reserved and taken normal events.
//!   An extra sticky overflow slot triggers a hardware block. A fresh
//!   attachment requires successful detachment or independent reset.
use crate::{
    cspace::{AGAIN, BUSY, EXHAUSTED, NO_RESOURCE, REVOKED, STALE, Space},
    invoke::{
        DENIED, INVALID, INVOKE, NO_CALL, NO_METHOD, RANGE, Reply, Request, SIGNAL, TIMEOUT,
        UNSUPPORTED, WRONG_TYPE,
    },
    ipc::{Control, Notification, Wait},
};
use core::sync::atomic::{AtomicU64, Ordering};
mod drain;
mod fault;
#[cfg(test)]
mod tests;
pub use fault::Fault;

pub const DOMAIN: u64 = 1 << 19;
pub const READ: u64 = 1 << 5;
pub const WRITE: u64 = 1 << 6;
const MAP: u64 = 1 << 8;
const ROOT: u64 = (1 << 15) | 16;
const RESET: u64 = 2;
const REPLAY: u64 = 8;
pub const QUARANTINED: i64 = -21;
type Result<T> = core::result::Result<T, i64>;

fn serial() -> Result<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| EXHAUSTED)
}

/// Trusted directory facts. The authority is the group grant OID, never
/// the numeric device identifier or a user-supplied BDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Root {
    pub oid: u64,
    pub authority: u64,
    pub domain: u64,
    pub bits: u8,
    pub shift: u8,
    pub version: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub root: u64,
    pub id: u64,
    pub base: u64,
    pub bytes: u64,
    pub access: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub group: u64,
    pub root: u64,
    pub binding: u64,
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drain {
    Stop,
    Detach,
    Reset,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Device,
    Cpu,
}

/// HAL and protected address-space owner. Calls run under one ownership
/// protocol. Attach requires a quiescent default-deny group. Start verifies
/// the current mappings and routing. An ordinary error commits nothing.
/// QUARANTINED means the device cannot be proven safe. Block closes admission
/// immediately and is idempotent. Drain returns AGAIN until writes have
/// stopped. Detach and reset also retire routing, remapping caches, device
/// translations and unresolved transactions. Reset covers only this group.
/// Sync must not touch unauthorized neighbors on noncoherent platforms.
/// Retry must synchronize the supplied root version and replay only the
/// identified original transaction. No interface here issues a hardware grant.
pub trait Hardware {
    fn root(&self, oid: u64) -> Result<Root>;
    fn mapping(&self, root: Root, id: u64) -> Result<Mapping>;
    fn attach(&mut self, key: Key, root: Root) -> Result<()>;
    fn start(&mut self, key: Key, root: Root) -> Result<()>;
    fn block(&mut self, key: Key) -> Result<()>;
    fn drain(&mut self, key: Key, op: Drain) -> Result<()>;
    fn sync(
        &mut self,
        root: Root,
        map: Mapping,
        offset: u64,
        bytes: u64,
        phase: Phase,
    ) -> Result<()>;
    fn resolve(&mut self, key: Key, event: Fault, retry: bool, version: u64) -> Result<()>;
}

pub struct Caller<'a, const N: usize, const W: usize> {
    pub space: &'a mut Space<N>,
    pub subject: u64,
    pub notify: &'a Notification<W>,
    pub allowed: u64,
    pub now: u64,
    pub out: &'a mut Control,
}

#[derive(Clone, Copy)]
struct Binding {
    key: Key,
    instance: u64,
    root_bits: u8,
    handles: [u64; 3],
    leases: [u64; 3],
    mask: u64,
}
impl Binding {
    fn live<const N: usize>(&self, s: &Space<N>) -> Result<()> {
        if self.instance != s.identity() {
            return Err(STALE);
        }
        for (i, need) in [DOMAIN, ROOT, SIGNAL].into_iter().enumerate() {
            let h = self.handles[i];
            if !s.lookup(h).is_ok_and(|v| v.rights & need == need)
                || s.validate_lease(self.leases[i], h, need).is_err()
            {
                return Err(REVOKED);
            }
        }
        Ok(())
    }
    fn release<const N: usize>(self, s: &mut Space<N>) -> Result<()> {
        if self.instance != s.identity() {
            return Err(STALE);
        }
        for id in self.leases.into_iter().rev() {
            s.complete(id)?;
        }
        Ok(())
    }
}

pub struct Group<const F: usize, const W: usize> {
    oid: u64,
    id: u64,
    bits: u8,
    shifts: u64,
    features: u64,
    binding: Option<Binding>,
    ticket: Option<drain::Ticket>,
    running: bool,
    blocked: bool,
    retiring: bool,
    removed: bool,
    isolated: bool,
    faults: fault::Queue<F, W>,
}
impl<const F: usize, const W: usize> Group<F, W> {
    /// Only the trusted directory creates this unique record, after checking
    /// the entire hardware isolation boundary and all advertised features.
    pub fn new(oid: u64, id: u64, bits: u8, shifts: u64, features: u64) -> Result<Self> {
        if F == 0
            || oid == 0
            || bits == 0
            || bits > 64
            || shifts == 0
            || shifts & 0xfff != 0
            || bits < 64 && shifts >> bits != 0
            || features & !31 != 0
        {
            return Err(INVALID);
        }
        Ok(Self {
            oid,
            id,
            bits,
            shifts,
            features,
            binding: None,
            ticket: None,
            running: false,
            blocked: false,
            retiring: false,
            removed: false,
            isolated: false,
            faults: fault::Queue::new(),
        })
    }
    fn root(&self, hw: &impl Hardware, oid: u64) -> Result<Root> {
        let r = hw.root(oid)?;
        if r.oid != oid || r.authority != self.oid || r.domain != 2 {
            return Err(DENIED);
        }
        if r.version == 0
            || r.bits > self.bits
            || r.shift >= r.bits
            || self.shifts & (1 << r.shift) == 0
        {
            return Err(UNSUPPORTED);
        }
        Ok(r)
    }
    fn quarantine(&mut self, hw: &mut impl Hardware) -> i64 {
        self.isolated = true;
        if let Some(b) = self.binding {
            let _ = hw.block(b.key);
        }
        QUARANTINED
    }
    fn checked(&mut self, hw: &mut impl Hardware, r: Result<()>) -> Result<()> {
        if r == Err(QUARANTINED) {
            return Err(self.quarantine(hw));
        }
        r
    }
    fn sync<const N: usize>(
        &mut self,
        s: &Space<N>,
        req: Request,
        hw: &mut impl Hardware,
    ) -> Result<()> {
        let v = s.lookup(req.handle)?;
        if v.ty != 3 {
            return Err(WRONG_TYPE);
        }
        if v.rights & MAP == 0 {
            return Err(DENIED);
        }
        let [id, offset, bytes, phase] = req.args;
        let phase = match phase {
            1 => Phase::Device,
            2 => Phase::Cpu,
            _ => return Err(INVALID),
        };
        if bytes == 0 || id == 0 {
            return Err(INVALID);
        }
        if self.isolated || self.removed {
            return Err(QUARANTINED);
        }
        if let Some(b) = self.binding
            && b.key.root == v.oid
        {
            b.live(s)?;
            if self.ticket.is_some() || self.blocked {
                return Err(BUSY);
            }
        }
        let root = self.root(hw, v.oid)?;
        let m = hw.mapping(root, id)?;
        if m.root != v.oid || m.id != id {
            return Err(STALE);
        }
        if m.access == 0 || m.access & !(READ | WRITE) != 0 {
            return Err(DENIED);
        }
        if !m.bytes.is_power_of_two()
            || m.bytes.trailing_zeros() < u32::from(root.shift)
            || self.shifts & m.bytes == 0
            || m.base % m.bytes != 0
            || u128::from(m.base) + u128::from(m.bytes) > 1u128 << root.bits
            || offset.checked_add(bytes).is_none_or(|end| end > m.bytes)
        {
            return Err(RANGE);
        }
        let result = hw.sync(root, m, offset, bytes, phase);
        self.checked(hw, result)
    }

    fn attach<const N: usize, const V: usize>(
        &mut self,
        ctx: &mut Caller<N, V>,
        req: Request,
        hw: &mut impl Hardware,
    ) -> Result<Reply> {
        let [dma, notify, mask, z] = req.args;
        if z != 0 {
            return Err(INVALID);
        }
        let s = &mut *ctx.space;
        let v = s.lookup(dma)?;
        if v.ty != 3 {
            return Err(WRONG_TYPE);
        }
        if v.rights & ROOT != ROOT {
            return Err(DENIED);
        }
        ctx.notify.check_signal(s, notify, ctx.allowed, mask)?;
        if self.removed || self.isolated {
            return Err(QUARANTINED);
        }
        if self.binding.is_some() {
            return Err(BUSY);
        }
        let root = self.root(hw, v.oid)?;
        let key = Key {
            group: self.id,
            root: v.oid,
            binding: serial()?,
            generation: serial()?,
        };
        let mut b = Binding {
            key,
            instance: s.ensure_instance()?,
            root_bits: root.bits,
            handles: [req.handle, dma, notify],
            leases: [0; 3],
            mask,
        };
        for (i, right) in [DOMAIN, ROOT, SIGNAL].into_iter().enumerate() {
            match s.admit(b.handles[i], right) {
                Ok(id) => b.leases[i] = id,
                Err(e) => {
                    for &lease in &b.leases[..i] {
                        s.complete(lease)?;
                    }
                    return Err(e);
                }
            }
        }
        match hw.attach(key, root) {
            Ok(()) => self.binding = Some(b),
            Err(QUARANTINED) => {
                self.binding = Some(b);
                return Err(self.quarantine(hw));
            }
            Err(e) => {
                b.release(s)?;
                return Err(e);
            }
        }
        Ok(Reply(0, key.binding, key.generation))
    }

    pub fn invoke<const N: usize, const V: usize>(
        &mut self,
        mut ctx: Caller<N, V>,
        req: Request,
        hw: &mut impl Hardware,
    ) -> Wait {
        self.call(&mut ctx, req, hw)
            .unwrap_or_else(|e| Wait::Ready(Reply::error(e)))
    }
    fn call<const N: usize, const V: usize>(
        &mut self,
        ctx: &mut Caller<N, V>,
        req: Request,
        hw: &mut impl Hardware,
    ) -> Result<Wait> {
        if req.number != INVOKE {
            return Err(NO_CALL);
        }
        let op = req.method as u32;
        if op != 0x314 && !(0x430..=0x436).contains(&op) {
            return Err(NO_METHOD);
        }
        if req.method >> 32 != 0 || ctx.subject == 0 {
            return Err(INVALID);
        }
        if op == 0x314 {
            self.sync(ctx.space, req, hw)?;
            return Ok(Wait::Ready(Reply(0, 0, 0)));
        }
        let v = ctx.space.lookup(req.handle)?;
        if v.ty != 4 {
            return Err(WRONG_TYPE);
        }
        if v.oid != self.oid || v.rights & DOMAIN == 0 {
            return Err(DENIED);
        }
        if op == 0x430 {
            return self.attach(ctx, req, hw).map(Wait::Ready);
        }
        let [token, second, c, d] = req.args;
        let b = self.binding.ok_or(STALE)?;
        if token != b.key.binding || op <= 0x434 && second != b.key.generation {
            return Err(STALE);
        }
        if op != 0x436 && c | d != 0 {
            return Err(INVALID);
        }
        b.live(ctx.space)?;
        if op == 0x435 {
            return self.faults.next(
                ctx,
                req.handle,
                token,
                second,
                self.blocked || self.removed || self.isolated,
            );
        }
        if self.isolated || self.removed {
            return Err(QUARANTINED);
        }
        if self.ticket.is_some() || self.retiring {
            return Err(BUSY);
        }
        match op {
            0x431 => {
                if self.running || self.blocked {
                    return Err(BUSY);
                }
                let root = self.root(hw, b.key.root)?;
                let result = hw.start(b.key, root);
                self.checked(hw, result)?;
                self.running = true;
            }
            0x432..=0x434 => return self.submit(ctx.space, ctx.subject, op, hw).map(Wait::Ready),
            0x436 => self.resolve(hw, b, second, c, d)?,
            _ => return Err(NO_METHOD),
        }
        Ok(Wait::Ready(Reply(0, 0, 0)))
    }
}
