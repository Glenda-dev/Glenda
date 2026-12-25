//! Boot-only §0418 + §0410 budget reference. No scheduler ring is exposed.
use super::*;
use core::sync::atomic::AtomicU64;
use glenda_core::carrier::reserve::Slot;
use glenda_core::invoke::INVALID;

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
    require(slot.release(id) == Err(BUSY));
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
    pub(super) fn retire(mut self) {
        let id = self.slot.id();
        require(self.slot.release(id) == Err(BUSY));
        require(self.slot.unbind().is_ok());
        require(self.slot.release(id + 1) == Err(STALE));
        require(self.slot.release(id).is_ok() && self.slot.release(id) == Err(STALE));
        log(format_args!(
            "GLENDA:ENTRY_RELEASE id={id} live=0 stale=denied"
        ));
    }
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
