//! Single-CPU cooperative checkpoint. Only the boot owner can stop and
//! resume this instance. The service lends no SP, ticket or reply handle.
use super::*;
use glenda_core::invoke::SELF;

// Written by the pause trampoline while IRQs are masked, consumed as soon
// as the boot stack is active again. Never visible through the wire ABI.
static mut SAVED: u64 = 0;
pub(super) static SENDER: Mutex<Option<Worker>> = Mutex::new(None);
pub(super) static PARKED: Mutex<Option<Worker>> = Mutex::new(None);

#[derive(Default)]
pub(super) struct Stop {
    pub saved: u64,
    pub charge: Option<u64>,
    pub expired: Option<u64>,
    pub message: Option<u64>,
    pub reply: Option<u64>,
    ticket: u64,
    done: Option<(u64, u64)>,
}

fn last_stop(mode: Mode) -> u64 {
    match mode {
        Mode::Sender | Mode::Receiver => 33,
        _ => 21,
    }
}

impl Worker {
    pub(super) fn stop_request(&mut self, caller: &Caller<256>, req: Request) -> Reply {
        let t = &mut self.stop;
        if req.args[1..] != [0; 3] {
            return Reply::error(UNSUPPORTED);
        }
        if req.method == 0x523 {
            if t.saved == 0 || t.message.is_none() || t.ticket != 0 {
                return Reply::error(BUSY);
            }
            let old = match self
                .thread
                .stop(caller, req.handle, req.args[0], &mut self.host)
            {
                Ok(old) => old,
                Err(e) => return Reply::error(e),
            };
            // A single preallocated slot scoped to this boot owner and
            // this unique Thread. Never interchangeable with CSpace tickets.
            // The sequence starts at 5 and advances by 4. Each stop has a
            // distinct ticket even when it reuses the same physical slot.
            require(old.seq <= last_stop(self.mode) && self.host.r.id.principal <= u32::MAX as u64);
            t.ticket = (1 << 63) | (old.seq << 32) | self.host.r.id.principal;
            self.old = Some(old);
            return Reply(-16, t.ticket, 0);
        }
        if req.handle != SELF
            || !caller
                .space
                .lookup(req.handle)
                .is_ok_and(|v| v.ty == 5 && v.oid == SELF && v.rights & 8192 != 0)
        {
            return Reply::error(DENIED);
        }
        if req.args[0] != t.ticket || t.ticket == 0 {
            return Reply::error(STALE);
        }
        let Some((seq, id)) = t.done else {
            return Reply::error(AGAIN);
        };
        if req.method == 0x501 {
            return Reply(0, 1, 0);
        }
        t.ticket = 0;
        t.done = None;
        Reply(0, seq, id)
    }
}

/// Interrupts masked. The scheduler consumes the saved SP exactly once.
pub(super) fn park() {
    crate::preempt::arm_nested(u64::MAX);
    // SAFETY: Both callers have dropped all locks and saved the live
    // continuation on the original guarded stack before switching roots.
    unsafe { glenda_native_pause(&raw mut SAVED) };
}

pub(super) fn pause(message: u64) -> u64 {
    let identity;
    machine::disable_preemption();
    {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        identity = (
            w.host.r.id.principal,
            w.thread.instance(),
            w.host.r.tls,
            w.host.deadline,
        );
        let now = machine::ticks();
        w.charge(now);
        require(
            w.stop.message.replace(message).is_none()
                && w.observed
                && w.used < w.allowance
                && now < w.host.deadline,
        );
    }
    park();
    let result = {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        let (principal, old, base, deadline) = identity;
        if matches!(
            w.mode,
            Mode::Chain | Mode::Rival | Mode::Sender | Mode::Receiver | Mode::Policy
        ) {
            require(machine::ticks() < deadline);
            w.host.deadline = w.host.deadline.min(deadline);
            w.rearm(w.start);
        }
        let current = w.thread.instance();
        require(
            w.host.r.id.principal == principal
                && base == tls()
                && word(tls(), 8) == principal
                && old.oid == current.oid
                && old.generation == current.generation
                && old.cpu == current.cpu
                && current.seq == old.seq + 4
                && w.stop.charge.is_some(),
        );
        require(
            w.host.roots.0 == machine::root()
                && w.host.r.tls == tls()
                && w.stop.saved == 0
                && w.stop.message.is_none(),
        );
        w.stop.reply.take().unwrap()
    };
    machine::enable_preemption();
    result
}

/// The boot stack is active, the service root retired and IRQs masked.
pub(super) fn capture(w: &mut Worker) {
    // SAFETY: This CPU is the sole consumer of the non-reentrant trampoline.
    let sp = unsafe { core::ptr::replace(&raw mut SAVED, 0) };
    let stack = w.host.r.stack;
    require(
        sp % 16 == 0
            && sp >= stack
            && sp
                .checked_add(128)
                .is_some_and(|end| end <= stack + STACK_BYTES),
    );
    w.stop.saved = sp;
}

pub(super) fn stop() -> u64 {
    let (gateway, h, seq) = {
        let state = THREAD.lock();
        let w = state.as_ref().unwrap();
        (
            w.host.r.id.invoke_va,
            w.host.r.handles[0],
            w.thread.instance().seq,
        )
    };
    let call = |target, op, p| machine::invoke(gateway, INVOKE, target, op, [p, 0, 0, 0]);
    require(call(h, 0x523, seq - 1) == Reply::error(STALE));
    let Reply(-16, ticket, 0) = call(h, 0x523, seq) else {
        fail("native stop")
    };
    require(call(h, 0x523, seq) == Reply::error(BUSY));
    require(call(SELF, 0x501, ticket) == Reply::error(AGAIN));
    require(call(SELF, 0x502, ticket) == Reply::error(AGAIN));
    require(call(SELF, 0x501, ticket + 1) == Reply::error(STALE));
    if seq > 5 {
        let previous = ticket - (4 << 32);
        require(call(SELF, 0x501, previous) == Reply::error(STALE));
        require(call(SELF, 0x502, previous) == Reply::error(STALE));
    }
    {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        let old = w.old.take().unwrap();
        require(w.thread.activate(old, &mut w.host) == Err(STALE));
        require(w.thread.progress(old, &mut w.host) == Err(AGAIN));
        w.host.off_stack = true;
        require(w.used > 0);
        if let Some(prior) = w.stop.charge.replace(w.used) {
            if matches!(w.mode, Mode::Sender | Mode::Receiver | Mode::Policy) {
                require(prior < w.allowance && w.used < w.allowance && seq <= last_stop(w.mode));
            } else {
                require(
                    w.mode == Mode::Chain
                        && prior >= w.allowance
                        && w.used < w.allowance
                        && w.stop.expired.replace(prior).is_none(),
                );
            }
        }
        w.stop.done = Some(w.thread.progress(old, &mut w.host).unwrap());
        require(w.thread.progress(old, &mut w.host) == Err(STALE));
    }
    require(call(SPACE, 0x502, ticket) == Reply::error(DENIED));
    require(call(SELF, 0x501, ticket) == Reply(0, 1, 0));
    let Reply(0, stopped, id) = call(SELF, 0x502, ticket) else {
        fail("native finish")
    };
    require(stopped == seq + 1 && id != 0 && call(SELF, 0x502, ticket) == Reply::error(STALE));
    require(call(h, 0x521, 0) == Reply(0, 1, stopped));
    let mut w = THREAD.lock().take().unwrap();
    INSTALLED.store(false, Ordering::Release);
    let message = w.stop.message.take().unwrap();
    let slot = if matches!(w.mode, Mode::Sender | Mode::Rival) {
        &SENDER
    } else {
        &PARKED
    };
    require(slot.lock().replace(w).is_none());
    message
}

pub(super) fn resume(value: u64) -> Result<(), i64> {
    resume_chain(value).map(|m| require(m.is_none()))
}
pub(super) fn resume_chain(value: u64) -> Result<Option<u64>, i64> {
    restore(&PARKED, value)
}
pub(super) fn resume_sender() -> Result<(), i64> {
    restore(&SENDER, 0).map(|m| require(m.is_none()))
}
/// Alternate the exact two stopped dispatch owners, never a service-selected
/// target. The completion turn must precede the next reservation.
pub(super) fn dispatch_turn(expected: Option<u64>) -> Result<(), i64> {
    for (slot, mode) in [(&PARKED, Mode::Receiver), (&SENDER, Mode::Sender)] {
        require(slot.lock().as_ref().is_some_and(|w| w.mode == mode));
        require(restore(slot, 0)? == expected);
    }
    Ok(())
}
fn restore(slot: &Mutex<Option<Worker>>, value: u64) -> Result<Option<u64>, i64> {
    let mut w = slot.lock().take().unwrap();
    let seq = w.thread.instance().seq;
    let h = w.host.r.handles[0];
    let gateway = w.host.r.id.invoke_va;
    require(w.stop.reply.replace(value).is_none() && w.stop.saved != 0);
    require(THREAD.lock().replace(w).is_none());
    INSTALLED.store(true, Ordering::Release);
    let ready = |s| machine::invoke(gateway, INVOKE, h, 0x522, [s, 0, 0, 0]);
    require(ready(seq - 1) == Reply::error(STALE));
    require(ready(seq) == Reply(0, seq + 1, 0));
    launch(None)
}
