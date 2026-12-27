//! A taken fault retains its slot through resolution. A separate emergency
//! record survives exhaustion of the normal queue. No allocation in the
//! controller path and no raw HAL transaction cookie in the caller's RX.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub requester: u64,
    pub iova: u64,
    pub access: u64,
    pub reason: u64,
    pub replay: bool,
    pub version: u64,
    pub time_ns: u64,
    /// Private HAL identifier for this transaction. Never serialized.
    pub cookie: u64,
}
#[derive(Clone, Copy)]
enum State {
    New,
    Reserved(u64),
    Taken,
}
#[derive(Clone, Copy)]
struct Entry {
    id: u64,
    key: Key,
    event: Fault,
    state: State,
}
impl Entry {
    fn deliver(&mut self, out: &mut Control) -> Reply {
        let f = self.event;
        let words = [
            self.id,
            self.key.binding,
            self.key.generation,
            f.requester,
            f.iova,
            f.access,
            f.reason,
            u64::from(f.replay),
            f.version,
            f.time_ns,
        ];
        for (dst, word) in out.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        self.state = State::Taken;
        Reply(0, self.id, 0)
    }
}
#[derive(Clone, Copy)]
struct Sleeper {
    id: u64,
    instance: u64,
    subject: u64,
    handle: u64,
    token: u64,
    deadline: u64,
    error: Option<i64>,
}
fn expired(deadline: u64, now: u64) -> bool {
    deadline != u64::MAX && deadline <= now
}
pub(super) struct Queue<const F: usize, const W: usize> {
    entries: [Option<Entry>; F],
    overflow: Option<Entry>,
    last: u64,
    sleepers: [Option<Sleeper>; W],
}
impl<const F: usize, const W: usize> Queue<F, W> {
    pub(super) fn new() -> Self {
        Self {
            entries: [None; F],
            overflow: None,
            last: 0,
            sleepers: [None; W],
        }
    }
    fn records(&mut self) -> impl Iterator<Item = &mut Entry> {
        self.entries
            .iter_mut()
            .chain(core::iter::once(&mut self.overflow))
            .flatten()
    }
    fn first(&mut self) -> Option<&mut Entry> {
        self.records()
            .filter(|e| matches!(e.state, State::New))
            .min_by_key(|e| e.id)
    }
    fn assigned(&mut self, id: u64) -> Option<&mut Entry> {
        self.records()
            .find(|e| matches!(e.state,State::Reserved(n) if n==id))
    }
    pub(super) fn retire(&mut self) {
        self.entries.fill(None);
        self.last = 0;
        self.overflow = None;
        for w in self.sleepers.iter_mut().flatten() {
            w.error.get_or_insert(REVOKED);
        }
    }
    // A waiter which lost its grant cannot starve another eligible waiter.
    fn dispatch<const N: usize>(&mut self, s: &Space<N>, now: u64) {
        for i in 0..W {
            let Some(w) = self.sleepers[i] else { continue };
            if w.error.is_some() {
                continue;
            }
            let reserved = self.assigned(w.id);
            let code = if !s.lookup(w.handle).is_ok_and(|v| v.rights & DOMAIN != 0) {
                REVOKED
            } else if reserved.is_none() && expired(w.deadline, now) {
                TIMEOUT
            } else {
                continue;
            };
            if let Some(e) = reserved {
                e.state = State::New;
            }
            self.sleepers[i] = Some(Sleeper {
                error: Some(code),
                ..w
            });
        }
        for _ in 0..W {
            let mut first = None;
            for i in 0..W {
                if let Some(w) = self.sleepers[i]
                    && w.error.is_none()
                    && self.assigned(w.id).is_none()
                    && first.is_none_or(|old| w.id < old)
                {
                    first = Some(w.id);
                }
            }
            let Some(id) = first else { break };
            let Some(e) = self.first() else { break };
            e.state = State::Reserved(id);
        }
    }
    pub(super) fn next<const N: usize, const V: usize>(
        &mut self,
        ctx: &mut Caller<N, V>,
        handle: u64,
        token: u64,
        deadline: u64,
        closed: bool,
    ) -> Result<Wait> {
        self.dispatch(ctx.space, ctx.now);
        if let Some(e) = self.first() {
            return Ok(Wait::Ready(e.deliver(ctx.out)));
        }
        if closed {
            return Err(QUARANTINED);
        }
        if deadline == 0 {
            return Err(AGAIN);
        }
        if expired(deadline, ctx.now) {
            return Err(TIMEOUT);
        }
        let slot = self
            .sleepers
            .iter_mut()
            .find(|x| x.is_none())
            .ok_or(NO_RESOURCE)?;
        let id = serial()?;
        *slot = Some(Sleeper {
            id,
            instance: ctx.space.identity(),
            subject: ctx.subject,
            handle,
            token,
            deadline,
            error: None,
        });
        Ok(Wait::Sleeping(id))
    }
}

impl<const F: usize, const W: usize> Group<F, W> {
    /// Resume a parked FaultNext under the original scheduler identity.
    /// A prior assignment wins over timeout/cancel, but not revocation.
    pub fn resume<const N: usize>(
        &mut self,
        s: &Space<N>,
        subject: u64,
        id: u64,
        now: u64,
        cancel: bool,
        out: &mut Control,
    ) -> Result<Reply> {
        let q = &mut self.faults;
        let pos = q
            .sleepers
            .iter()
            .position(|w| {
                w.is_some_and(|v| v.id == id && v.instance == s.identity() && v.subject == subject)
            })
            .ok_or(STALE)?;
        let w = q.sleepers[pos].ok_or(STALE)?;
        if let Some(e) = w.error {
            q.sleepers[pos] = None;
            return Ok(Reply::error(e));
        }
        if !self
            .binding
            .is_some_and(|b| b.key.binding == w.token && b.live(s).is_ok())
        {
            q.sleepers[pos] = None;
            return Ok(Reply::error(REVOKED));
        }
        q.dispatch(s, now);
        let reply = if let Some(e) = q.sleepers[pos].and_then(|w| w.error) {
            Reply::error(e)
        } else if let Some(e) = q.assigned(id) {
            e.deliver(out)
        } else if cancel {
            Reply::error(-13)
        } else if self.isolated || self.removed || self.blocked {
            Reply::error(QUARANTINED)
        } else {
            return Err(AGAIN);
        };
        q.sleepers[pos] = None;
        Ok(reply)
    }

    /// The HAL supplies the key captured at admission and an immutable
    /// transaction snapshot. On overflow it must retain or abort the excess
    /// transactions as part of whole-group isolation.
    pub fn record<const N: usize, const V: usize>(
        &mut self,
        s: &Space<N>,
        notify: &mut Notification<V>,
        allowed: u64,
        key: Key,
        f: Fault,
        hw: &mut impl Hardware,
    ) -> Result<()> {
        let b = self.binding.ok_or(STALE)?;
        if b.key != key || b.instance != s.identity() {
            return Err(STALE);
        }
        if self.isolated {
            return Err(QUARANTINED);
        }
        if !self.running && f.reason != 5 {
            return Err(STALE);
        }
        if !matches!(f.reason, 1..=5)
            || f.version == 0
            || f.replay && (self.features & REPLAY == 0 || f.reason >= 4)
            || f.reason < 4 && !matches!(f.access, READ | WRITE)
            || b.root_bits < 64 && f.iova >> b.root_bits != 0
        {
            return Err(self.quarantine(hw));
        }
        self.removed |= f.reason == 5;
        let q = &mut self.faults;
        if q.last == u64::MAX {
            return Err(EXHAUSTED);
        }
        if q.overflow.is_some() {
            return Err(NO_RESOURCE);
        }
        let exhausted = q.last >= u64::MAX - 1;
        let overflow = exhausted || f.reason == 4 || q.entries.iter().all(Option::is_some);
        let id = if exhausted { u64::MAX } else { q.last + 1 };
        q.last = id;
        let event = if overflow {
            Fault {
                reason: 4,
                replay: false,
                cookie: 0,
                ..f
            }
        } else {
            f
        };
        let entry = Entry {
            id,
            key,
            event,
            state: State::New,
        };
        if overflow {
            q.overflow = Some(entry);
        } else {
            *q.entries
                .iter_mut()
                .find(|x| x.is_none())
                .ok_or(NO_RESOURCE)? = Some(entry);
        }
        let live = b.live(s);
        if overflow || self.removed || live.is_err() {
            self.blocked = true;
            if hw.block(key).is_err() {
                self.isolated = true;
            }
        }
        live?;
        self.faults.dispatch(s, f.time_ns);
        if notify.signal(s, b.handles[2], allowed, b.mask).is_err() {
            return Err(self.quarantine(hw));
        }
        if self.isolated {
            return Err(QUARANTINED);
        }
        if overflow {
            return Err(if exhausted { EXHAUSTED } else { NO_RESOURCE });
        }
        Ok(())
    }

    pub(super) fn resolve(
        &mut self,
        hw: &mut impl Hardware,
        b: Binding,
        id: u64,
        action: u64,
        version: u64,
    ) -> Result<()> {
        if action > 1 {
            return Err(INVALID);
        }
        let root = self.root(hw, b.key.root)?;
        if root.version != version {
            return Err(STALE);
        }
        let e = self
            .faults
            .records()
            .find(|e| e.id == id && matches!(e.state, State::Taken))
            .copied()
            .ok_or(STALE)?;
        if action == 1 {
            if !e.event.replay || self.features & REPLAY == 0 {
                return Err(UNSUPPORTED);
            }
            if !self.running || self.blocked {
                return Err(BUSY);
            }
            if version <= e.event.version {
                return Err(STALE);
            }
        }
        if e.event.reason != 4 {
            let result = hw.resolve(b.key, e.event, action == 1, version);
            self.checked(hw, result)?;
        }
        let slot = self
            .faults
            .entries
            .iter_mut()
            .chain(core::iter::once(&mut self.faults.overflow))
            .find(|s| s.is_some_and(|r| r.id == id))
            .ok_or(STALE)?;
        *slot = None;
        Ok(())
    }
}
