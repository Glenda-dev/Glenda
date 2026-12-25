//! Boot-only §0418 + §0410 budget reference. No scheduler ring is exposed.
use super::*;
use core::sync::atomic::AtomicU64;
use glenda_core::carrier::reserve::Slot;
use glenda_core::invoke::{Context, INVALID, SELF, TIMEOUT};

// Holds the one boot reservation while the original carrier is off-stack.
// No pointer to either ticket pool or a service stack crosses Invoke.
static RETIRING: Mutex<Option<Slot>> = Mutex::new(None);
pub(super) fn withdraw(req: Request) -> Option<Reply> {
    let admit = |slot: &mut Slot| {
        let fallback = rescue::fallback(slot.cpu());
        slot.unreserve(
            Context::First(&mut INITIAL.lock()),
            req.handle,
            req.args,
            fallback,
        )
        .map_or_else(Reply::error, |ticket| Reply(-16, ticket, 0))
    };
    if INSTALLED.load(Ordering::Acquire) {
        let mut state = THREAD.lock();
        let w = state.as_mut()?;
        if w.mode != Mode::Policy {
            return None;
        }
        return Some(admit(&mut w.host.reserve.as_mut()?.slot));
    }
    RETIRING.lock().as_mut().map(admit)
}

const QUANTUM: u64 = 2_000_000;
static EXHAUSTIONS: AtomicU64 = AtomicU64::new(0);
pub(super) struct Entry {
    slot: Slot,
    due: u64,
    cpu_off: u64,
    refused: [u64; 3],
    cutoff: u64,
    active: Option<Instance>,
    limit: u64,
    charged: u64,
    denied: u64,
    irqs: u64,
}

impl Worker {
    pub(super) fn reserve(
        &mut self,
        caller: &Caller<256>,
        req: Request,
    ) -> Result<(u64, u64), i64> {
        if self.mode != Mode::Policy || self.host.reserve.is_some() {
            return Err(BUSY);
        }
        let r = &self.host.r;
        let slot = Slot::reserve(
            caller,
            req.handle,
            &self.thread,
            req.args,
            r.boot,
            machine::ticks(),
        )?;
        let id = slot.id();
        self.host.reserve = Some(Entry {
            slot,
            due: 0,
            cpu_off: 0,
            refused: [0; 3],
            cutoff: 0,
            active: None,
            limit: 0,
            charged: 0,
            denied: 0,
            irqs: 0,
        });
        Ok((id, 0))
    }
}

/// The boot owner invokes ReserveEntry through the native gateway; only the
/// reference part of SchedBind runs internally. Never report a window epoch.
pub(super) fn install() {
    let (gateway, h, cpu, period) = {
        let state = THREAD.lock();
        let r = &state.as_ref().unwrap().host.r;
        (r.id.invoke_va, r.handles[0], r.cpu, r.boot.first_period())
    };
    let args = [h, cpu, QUANTUM, period];
    let call = |admin, args| machine::invoke(gateway, INVOKE, admin, 0x418, args);
    require(call(SPACE, args) == Reply::error(DENIED));
    require(call(ADMIN, [h, cpu + 1, QUANTUM, period]) == Reply::error(DENIED));
    let Reply(0, id, 0) = call(ADMIN, args) else {
        fail("entry reservation")
    };
    require(call(ADMIN, args) == Reply::error(BUSY));
    // No independent recovery handoff exists before the first publication.
    let remove = |h, args| machine::invoke(gateway, INVOKE, h, 0x419, args);
    require(remove(SPACE, [id, 0, 0, 0]) == Reply::error(DENIED));
    require(remove(ADMIN, [id, 0, 1, 0]) == Reply::error(INVALID));
    require(remove(ADMIN, [id + 1, 0, 0, 0]) == Reply::error(STALE));
    require(!rescue::fallback(cpu) && remove(ADMIN, [id, 0, 0, 0]) == Reply::error(BUSY));
    let mut state = THREAD.lock();
    let w = state.as_mut().unwrap();
    require(w.host.authorize(w.thread.instance()) == Err(DENIED));
    let r = &w.host.r;
    let boot = r.boot;
    let sched = 0x106
        + boot
            .grants()
            .position(|g| g.kind == 6 && g.id == cpu)
            .unwrap() as u64;
    let space = INITIAL.lock();
    let c = Caller {
        space: &space,
        space_oid: SPACE,
        principal: 1,
        first_root: true,
    };
    let slot = &mut w.host.reserve.as_mut().unwrap().slot;
    require(slot.id() == id && slot.claim(&w.thread) == Err(DENIED));
    require(slot.bind(&c, ADMIN, boot, [h, QUANTUM, period]) == Err(DENIED));
    require(slot.bind(&c, sched, boot, [h, QUANTUM + 1, period]) == Err(INVALID));
    require(slot.bind(&c, sched, boot, [h, QUANTUM, period]).is_ok());
    require(slot.bind(&c, sched, boot, [h, QUANTUM, period]) == Err(BUSY));
    drop(space);
    drop(state);
    log(format_args!(
        "GLENDA:ENTRY_BIND id={id} cpu={cpu} ns={QUANTUM} period={period} refs=1 duplicate=busy ordinary=denied"
    ));
}

impl Entry {
    pub(super) fn claim(&mut self, t: &Carrier) -> Result<(), i64> {
        self.slot.claim(t)?;
        require(self.slot.claim(t) == Err(BUSY) && self.slot.unbind() == Err(BUSY));
        self.refused = [0; 3];
        self.charged = 0;
        self.denied = 0;
        self.irqs = 0;
        Ok(())
    }
    pub(super) fn switch(&mut self, i: Instance) {
        require(self.active.replace(i).is_none());
        (self.due, self.cpu_off) = crate::preempt::withhold_first();
    }
    pub(super) fn open(&mut self, mut now: u64, deadline: u64) -> (u64, u64) {
        if self.cutoff == 0 {
            self.cutoff = deadline;
        }
        let deadline = deadline.min(self.cutoff);
        if self.limit != 0 {
            return (now, self.limit.min(deadline));
        }
        let active = self.active.unwrap();
        loop {
            require(now < deadline);
            match self.slot.open(active, now) {
                Ok(limit) => {
                    self.limit = limit;
                    return (now, limit.min(deadline));
                }
                Err(AGAIN) => {
                    require(self.slot.open(active, now) == Err(AGAIN));
                    self.denied += 1;
                    EXHAUSTIONS.fetch_add(1, Ordering::Release);
                    let next = self.slot.next().unwrap();
                    require(now < next && next < deadline);
                    let refused = now;
                    while machine::ticks() < next {
                        core::hint::spin_loop()
                    }
                    now = machine::ticks();
                    self.refused = [refused, next, now];
                }
                _ => fail("reserve open"),
            }
        }
    }
    pub(super) fn charge(&mut self, now: u64, elapsed: u64) {
        require(self.slot.close(now) == Ok(elapsed));
        self.limit = 0;
        self.charged = self.charged.checked_add(elapsed).unwrap();
    }
    pub(super) fn interrupt(&mut self) {
        self.irqs += 1;
    }
    pub(super) fn finish(&mut self, used: u64, hz: u64) -> Record {
        let i = self.active.take().unwrap();
        require(self.limit == 0 && self.charged == used && used > 0);
        require(self.slot.settle().is_ok() && self.slot.settle() == Err(STALE));
        let (end, ready, expires) = crate::preempt::restore_first();
        require(end >= self.cpu_off + used);
        Record {
            seq: i.seq,
            due: self.due,
            ready,
            expires,
            refused: self.refused,
            start: self.cpu_off,
            end,
            charged: used,
            hz,
            irqs: self.irqs,
            denied: self.denied,
        }
    }
    pub(super) fn retire(self, mut r: Reservation, thread: &Carrier) -> Result<(), i64> {
        let id = self.slot.id();
        let gateway = r.id.invoke_va;
        let h = r.handles[0];
        require(self.active.is_none() && self.limit == 0 && rescue::fallback(r.cpu));
        require(RETIRING.lock().replace(self.slot).is_none());
        let call = |handle, op, a, b| machine::invoke(gateway, INVOKE, handle, op, [a, b, 0, 0]);
        let remove = || call(ADMIN, 0x419, id, 0);
        require(remove() == Reply::error(BUSY));
        RETIRING.lock().as_mut().unwrap().unbind()?;
        let last = fill_pool(&r, &remove)?;
        let Reply(-16, ticket, 0) = remove() else {
            fail("reservation admission")
        };
        require(ticket == last.checked_add(1).unwrap() && remove() == Reply::error(BUSY));
        require(RETIRING.lock().as_mut().unwrap().claim(thread) == Err(DENIED));
        require(call(h, 0x501, ticket, 0) == Reply::error(DENIED));
        let poll = |op, t| call(SELF, op, t, 0);
        require(poll(0x501, ticket) == Reply::error(AGAIN));
        require(call(SELF, 0x501, ticket, 1) == Reply::error(TIMEOUT));
        require(poll(0x502, ticket) == Reply::error(AGAIN));

        // Hold a real, distinct rights drain on the pinned management root.
        // Both occupy the same Space and neither can consume the other.
        let revoke = INITIAL.lock().revoke(1, h)?;
        r.ticket = Some(revoke);
        require(revoke != ticket && poll(0x502, revoke) == Reply::error(AGAIN));
        log(format_args!(
            "GLENDA:ENTRY_PENDING id={id} ticket={ticket} revoke={revoke} sole=busy bound=busy claim=denied wait=timeout"
        ));
        r.release()?;
        require(poll(0x501, revoke) == Reply::error(STALE));
        require(poll(0x501, ticket) == Reply::error(AGAIN));
        RETIRING
            .lock()
            .as_mut()
            .unwrap()
            .drained(&mut INITIAL.lock())?;
        require(remove() == Reply::error(STALE));
        require(poll(0x501, ticket) == Reply(0, 1, 0) && poll(0x501, ticket) == Reply(0, 1, 0));
        require(poll(0x502, ticket) == Reply(0, 0, 0));
        require(
            poll(0x502, ticket) == Reply::error(STALE)
                && poll(0x501, ticket) == Reply::error(STALE),
        );
        require(RETIRING.lock().take().is_some());
        log(format_args!(
            "GLENDA:ENTRY_FINISH ticket={ticket} polls=2 finish=1 mixed=drained old=stale"
        ));
        log(format_args!(
            "GLENDA:ENTRY_RELEASE id={id} live=0 stale=denied"
        ));
        Ok(())
    }
}

/// Fill the actual first CSpace with terminal but unconsumed rights
/// tickets. Only a derived REV handle is closed. The original CPU grant
/// stays live and ownership of every outstanding ticket remains explicit.
#[inline(never)]
fn fill_pool(r: &Reservation, remove: &impl Fn() -> Reply) -> Result<u64, i64> {
    let sched = 0x106
        + r.boot
            .grants()
            .position(|g| g.kind == 6 && g.id == r.cpu)
            .ok_or(DENIED)? as u64;
    let mut held = [0u64; 256];
    for id in &mut held {
        let mut space = INITIAL.lock();
        let child = space.derive(sched, 8, 0)?;
        *id = space.revoke(1, child)?;
        space.progress(1, *id)?;
    }
    let last = held[255];
    require(remove() == Reply::error(glenda_core::cspace::NO_RESOURCE));
    for id in held {
        let mut space = INITIAL.lock();
        space.finish(1, id)?;
        require(space.finish(1, id) == Err(STALE));
    }
    log(format_args!(
        "GLENDA:ENTRY_FULL slots=256 last={last} remove=no_resource consumed=256"
    ));
    Ok(last)
}

pub(super) struct Record {
    seq: u64,
    due: u64,
    ready: u64,
    expires: u64,
    refused: [u64; 3],
    start: u64,
    end: u64,
    charged: u64,
    hz: u64,
    irqs: u64,
    denied: u64,
}
impl Record {
    pub(super) fn emit(self) {
        let Self {
            seq,
            due,
            ready,
            expires,
            refused: [reject, next, retry],
            start,
            end,
            charged,
            hz,
            irqs,
            denied,
        } = self;
        log(format_args!(
            "GLENDA:ENTRY_SLICE seq={seq} due={due} start={start} end={end} ready={ready} expires={expires} charged={charged} hz={hz} irq={irqs} denied={denied} reject={reject} next={next} retry={retry}"
        ));
    }
}

/// A real local IRQ must interrupt the policy carrier during the pause.
/// The existing outer wall and execution limits remain armed.
pub(super) fn exhaust() {
    let before = EXHAUSTIONS.load(Ordering::Acquire);
    while EXHAUSTIONS.load(Ordering::Acquire) == before {
        core::hint::spin_loop()
    }
}
