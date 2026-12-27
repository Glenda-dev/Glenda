//! One record per independently stoppable kind-4 source. The protected
//! directory maps an IRQ grant's OID to this record, never an input line
//! number. Serialize the record, its owning Space and target Notification
//! with local delivery masked. The hard path does not allocate or wait.
use crate::{
    cspace::{AGAIN, BUSY, EXHAUSTED, REVOKED, STALE, Space},
    invoke::{
        DENIED, INVALID, INVOKE, NO_CALL, NO_METHOD, Reply, Request, SIGNAL, UNSUPPORTED,
        WRONG_TYPE,
    },
    ipc::Notification,
};
use core::sync::atomic::{AtomicU64, Ordering};
mod drain;
#[cfg(test)]
mod tests;
pub const IRQ: u64 = 1 << 16;
pub const QUARANTINED: i64 = -21;
type Result<T> = core::result::Result<T, i64>;

// Binding IDs cannot alias even after removal and recreation of a source.
fn generation() -> Result<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
        .map_err(|_| EXHAUSTED)
}

/// Only trusted controller adapters implement this interface. Bind installs
/// a masked route. Enable returns true only for a newly claimed event which
/// requires mask and EOI. Drain polls a hardware barrier without blocking.
/// AGAIN means no completion yet. A failed bind/enable must have no effect
/// unless it reports QUARANTINED. An unprovable stop must fail closed.
pub trait Hardware {
    fn online(&self, cpu: u64) -> bool;
    fn bind(&mut self, id: u64, cpu: u64, trigger: u64, binding: u64) -> Result<()>;
    fn enable(&mut self, id: u64, binding: u64) -> Result<bool>;
    fn mask(&mut self, id: u64, binding: u64) -> Result<()>;
    fn eoi(&mut self, id: u64, binding: u64) -> Result<()>;
    fn drain(&mut self, id: u64, binding: u64) -> Result<()>;
    fn route(&mut self, id: u64, old: u64, new: u64, cpu: u64) -> Result<()>;
    fn unbind(&mut self, id: u64, binding: u64) -> Result<()>;
}

#[derive(Clone, Copy)]
struct Binding {
    instance: u64,
    irq: u64,
    notify: u64,
    mask: u64,
    irq_lease: u64,
    notify_lease: u64,
    token: u64,
    seq: u64,
    masked: bool,
    pending: bool,
    replay: bool,
}
impl Binding {
    fn live<const N: usize>(&self, s: &Space<N>) -> Result<()> {
        if self.instance != s.identity() {
            return Err(STALE);
        }
        if !s.lookup(self.irq).is_ok_and(|v| v.rights & IRQ != 0)
            || !s.lookup(self.notify).is_ok_and(|v| v.rights & SIGNAL != 0)
        {
            return Err(REVOKED);
        }
        Ok(())
    }
    fn release<const N: usize>(&self, s: &mut Space<N>) -> Result<()> {
        if self.instance != s.identity() {
            return Err(STALE);
        }
        s.complete(self.notify_lease)?;
        s.complete(self.irq_lease)
    }
}

pub struct Source {
    oid: u64,
    id: u64,
    triggers: u64,
    binding: Option<Binding>,
    ticket: Option<drain::Ticket>,
    removed: bool,
    isolated: bool,
}
impl Source {
    /// One issuer per physical source. Class and supported trigger bits are
    /// validated HAL facts. No routine in this module creates any CSpace grant.
    pub fn new(oid: u64, id: u64, class: u64, triggers: u64) -> Result<Self> {
        if oid == 0 || !matches!((class, triggers), (1, 1..=15) | (2, 16)) {
            return Err(INVALID);
        }
        Ok(Self {
            oid,
            id,
            triggers,
            binding: None,
            ticket: None,
            removed: false,
            isolated: false,
        })
    }

    pub fn invoke<const N: usize, const W: usize>(
        &mut self,
        space: &mut Space<N>,
        subject: u64,
        request: Request,
        notify: &mut Notification<W>,
        allowed: u64,
        hw: &mut impl Hardware,
    ) -> Reply {
        self.call(space, subject, request, notify, allowed, hw)
            .unwrap_or_else(Reply::error)
    }
    fn call<const N: usize, const W: usize>(
        &mut self,
        s: &mut Space<N>,
        subject: u64,
        r: Request,
        n: &mut Notification<W>,
        allowed: u64,
        hw: &mut impl Hardware,
    ) -> Result<Reply> {
        if r.number != INVOKE {
            return Err(NO_CALL);
        }
        let op = r.method as u32;
        if !(0x420..=0x426).contains(&op) {
            return Err(NO_METHOD);
        }
        let view = s.lookup(r.handle)?;
        if view.ty != 4 {
            return Err(WRONG_TYPE);
        }
        if view.oid != self.oid || view.rights & IRQ == 0 {
            return Err(DENIED);
        }
        let [a, b, c, d] = r.args;
        if r.method >> 32 != 0
            || subject == 0
            || (op != 0x420
                && (d != 0
                    || c > u64::from(op == 0x422)
                    || matches!(op, 0x423 | 0x425 | 0x426) && b != 0))
        {
            return Err(INVALID);
        }
        if op == 0x420 {
            n.check_signal(s, a, allowed, b)?;
            if d > 4 {
                return Err(INVALID);
            }
            if self.triggers & (1 << d) == 0 || !hw.online(c) {
                return Err(UNSUPPORTED);
            }
            if self.isolated || self.removed {
                return Err(QUARANTINED);
            }
            if self.binding.is_some() {
                return Err(BUSY);
            }
            let token = generation()?;
            let instance = s.ensure_instance()?;
            let irq_lease = s.admit(r.handle, IRQ)?;
            let notify_lease = match s.admit(a, SIGNAL) {
                Ok(l) => l,
                Err(e) => {
                    s.complete(irq_lease)?;
                    return Err(e);
                }
            };
            let binding = Binding {
                instance,
                irq: r.handle,
                notify: a,
                mask: b,
                irq_lease,
                notify_lease,
                token,
                seq: 0,
                masked: true,
                pending: false,
                replay: false,
            };
            if let Err(e) = hw.bind(self.id, c, d, token) {
                if e == QUARANTINED {
                    self.isolated = true;
                    self.binding = Some(binding)
                } else {
                    binding.release(s)?
                }
                return Err(e);
            }
            self.binding = Some(binding);
            return Ok(Reply(0, token, 0));
        }
        let current = self.binding.ok_or(STALE)?;
        if current.token != a || current.instance != s.identity() {
            return Err(STALE);
        }
        if matches!(op, 0x421 | 0x422) && b != current.seq {
            return Err(STALE);
        }
        if op == 0x426 {
            return Ok(Reply(
                0,
                current.seq,
                u64::from(current.masked)
                    | (u64::from(current.pending) << 1)
                    | (u64::from(self.removed) << 2)
                    | (u64::from(current.seq == u64::MAX) << 3),
            ));
        }
        if self.isolated || self.removed {
            return Err(QUARANTINED);
        }
        if self.ticket.is_some() {
            return Err(BUSY);
        }
        current.live(s)?;
        if op >= 0x423 {
            return self.submit(s, subject, op, b, hw);
        }
        if op == 0x421 && (current.pending || !current.masked) {
            return Err(BUSY);
        }
        if op == 0x422 && !current.pending {
            return Err(STALE);
        }
        if op == 0x422 && c == 0 {
            self.binding.as_mut().ok_or(STALE)?.pending = false;
            return Ok(Reply(0, current.seq, 0));
        }
        if current.seq == u64::MAX {
            return Err(EXHAUSTED);
        }
        n.check_signal(s, current.notify, current.mask, current.mask)?;
        let claimed = if current.replay {
            false
        } else {
            match hw.enable(self.id, a) {
                Ok(value) => value,
                Err(e) => {
                    self.isolated = e == QUARANTINED;
                    return Err(e);
                }
            }
        };
        let bound = self.binding.as_mut().ok_or(STALE)?;
        bound.pending = false;
        bound.masked = false;
        bound.replay = false;
        if claimed {
            self.interrupt(s, n, a, hw)?
        } else if current.replay {
            self.publish(s, n)?
        }
        let state = self.binding.ok_or(STALE)?;
        Ok(Reply(0, state.seq, u64::from(op == 0x422 && state.pending)))
    }

    fn publish<const N: usize, const W: usize>(
        &mut self,
        s: &Space<N>,
        n: &mut Notification<W>,
    ) -> Result<()> {
        let b = self.binding.as_mut().ok_or(STALE)?;
        b.masked = true;
        b.seq = b.seq.checked_add(1).ok_or(EXHAUSTED)?;
        b.pending = true;
        // The event record is authoritative before the notification wakes a waiter.
        n.signal(s, b.notify, b.mask, b.mask)?;
        Ok(())
    }

    /// An already claimed event. An invalid token is never completed against
    /// a replacement route. The adapter must retire stale claims on the old
    /// route before it can acknowledge drain.
    pub fn interrupt<const N: usize, const W: usize>(
        &mut self,
        s: &Space<N>,
        n: &mut Notification<W>,
        binding: u64,
        hw: &mut impl Hardware,
    ) -> Result<()> {
        let b = self.binding.as_mut().ok_or(STALE)?;
        if b.token != binding || b.instance != s.identity() {
            return Err(STALE);
        }
        let deliver = !b.masked && !self.removed && !self.isolated && self.ticket.is_none();
        b.masked = true;
        let mask = hw.mask(self.id, binding);
        let eoi = hw.eoi(self.id, binding);
        if mask.is_err() || eoi.is_err() {
            self.isolated = true;
            return Err(QUARANTINED);
        }
        b.live(s)?;
        if !deliver {
            b.replay = true;
            return Ok(());
        }
        self.publish(s, n)
    }
}
