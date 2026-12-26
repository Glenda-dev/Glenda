//! Boot-only cooperative wait inside a real register invocation. The
//! continuation stays on the protected caller stack, never in the wire data.
use super::*;
use glenda_core::{
    carrier::{
        Identity,
        wait::{Progress, Wait},
        watch::{self, Sleep, Watch},
    },
    invoke::{INVALID, TIMEOUT},
};

const SIGNAL: u64 = 4096;
const WAIT: u64 = 8192;
// Private fourth slot. The ordinary completion notification keeps Q|WAIT.
const HINT: u64 = 4;

const NOTIFY: u64 = 0x4000 + 14;

enum Step {
    Immediate(Reply),
    Park(Blocked),
}

enum Blocked {
    Ticket(Wait),
    Notice(Sleep),
}

impl Blocked {
    fn deadline(&self) -> u64 {
        match self {
            Self::Ticket(wait) => wait.deadline(),
            Self::Notice(sleep) => sleep.deadline(),
        }
    }
}

#[derive(Default)]
pub(super) struct Pending {
    wait: Option<Blocked>,
    ticket: Option<u64>,
    watch: Option<Watch>,
    lease: Option<u64>,
    armed: u64,
    idle: bool,
    slept: (u64, u64),
    pub(super) cutoff: Option<u64>,
    records: [Option<Record>; 2],
}

impl Worker {
    /// Commit object 5 of the protected 16-OID boot reservation. Objects
    /// 0..=4 were allocated and pinned by Reservation::new. Neither the
    /// management root nor a SIGNAL alias of StartInfo.notify is exported.
    fn reserve_watch(&mut self) -> Result<(), i64> {
        let r = &self.host.r;
        let initial = INITIAL.lock();
        let admin = initial.lookup(r.handles[1])?;
        let ordinal = r.id.principal.checked_sub(0x4000).ok_or(DENIED)?;
        if self.mode != Mode::Wait
            || !matches!(ordinal, 12..=15)
            || self.progress.watch.is_some()
            || self.host.image.is_some()
            || admin != r.views[1]
            || admin.ty != 4
            || admin.rights & (512 | 32768) != (512 | 32768)
            || admin.oid != 0x4000_0000 + ordinal * 16 + 1
        {
            return Err(DENIED);
        }
        let local = self.host.local.as_mut().ok_or(STALE)?;
        if local.lookup(r.id.space_h)?.oid != admin.oid
            || local.partition() != r.id.partition
            || local.lookup(r.id.notify_h)?.oid != r.views[2].oid
        {
            return Err(DENIED);
        }
        self.progress.watch = Some(Watch::create(local, r.id.principal, HINT, admin.oid + 4)?);
        Ok(())
    }
    /// Called only on the masked boot CPU, inside the same critical section
    /// as the 4→5 transition. No local Space reference can survive this call.
    pub(super) fn poll(&mut self, req: Request) -> Option<Reply> {
        let h = &mut self.host;
        require(
            self.observed
                && self.effective == h.r.id.principal
                && h.roots.0 == machine::root()
                && tls() == h.r.tls
                && !h.off_stack,
        );
        let mut local = h.local.take().unwrap();
        let now = h.r.boot.now_ns(machine::ticks());
        let action = if req.method == 0x703 {
            self.progress
                .watch
                .as_mut()
                .unwrap()
                .wait(&mut self.thread, &mut local, req, now, h)
                .map(|step| match step {
                    watch::Progress::Immediate(r) => Step::Immediate(r),
                    watch::Progress::Blocked(sleep) => Step::Park(Blocked::Notice(sleep)),
                })
        } else {
            self.thread
                .wait_progress(&mut local, req, now, h)
                .map(|step| match step {
                    Progress::Immediate(r) => Step::Immediate(r),
                    Progress::Blocked(wait) => Step::Park(Blocked::Ticket(wait)),
                })
        };
        h.local = Some(local);
        match action {
            Ok(Step::Immediate(r)) => Some(r),
            Err(code) => Some(Reply::error(code)),
            Ok(Step::Park(wait)) => {
                require(self.progress.wait.replace(wait).is_none());
                self.progress.armed = now;
                let seq = self.thread.instance().seq;
                self.charge(machine::ticks());
                let checked = machine::ticks();
                if self.used >= self.allowance || checked >= self.host.deadline {
                    self.timeout(checked);
                }
                require(self.stop.message.replace(seq).is_none());
                None
            }
        }
    }
    pub(super) fn wait_request(&mut self, req: Request) -> Reply {
        let h = &mut self.host;
        let id = h.r.id;
        let s = h.local.as_mut().unwrap();
        if matches!(req.method, 0x503 | 0x702 | 0x703) {
            return self
                .progress
                .watch
                .as_mut()
                .unwrap()
                .invoke(&self.thread, s, req)
                .unwrap_or_else(Reply::error);
        }
        if req.args[1..] != [0; 3] {
            return Reply::error(INVALID);
        }
        let a = req.args[0];
        match req.method {
            0x407
                if req.handle == id.space_h
                    && a == 0
                    && s.lookup(id.space_h).is_ok_and(|v| v.rights & 1 != 0) =>
            {
                Reply(0, h.r.boot.now_ns(machine::ticks()), h.r.boot.clock_hz())
            }
            7 if req.handle == id.thread_h => {
                s.restrict(id.principal, req.handle, a)
                    .map_or_else(Reply::error, |t| {
                        self.progress.ticket = Some(t);
                        Reply(-16, t, 0)
                    })
            }
            0x502
                if req.handle == id.thread_h
                    && s.lookup(req.handle).is_ok_and(|v| v.rights & WAIT != 0) =>
            {
                s.finish(id.principal, a)
                    .map_or_else(Reply::error, |_| Reply(0, 0, 0))
            }
            _ => Reply::error(DENIED),
        }
    }
    fn wake(&mut self, epoch: Instance, now: u64) -> Result<Reply, i64> {
        let mut local = self.host.local.take().unwrap();
        let result = match self.progress.wait.as_mut().unwrap() {
            Blocked::Ticket(wait) => {
                wait.wake(&mut self.thread, &mut local, epoch, now, &mut self.host)
            }
            Blocked::Notice(sleep) => sleep.wake(
                &mut self.thread,
                &mut local,
                self.progress.watch.as_mut().unwrap(),
                epoch,
                now,
                &mut self.host,
            ),
        };
        self.host.local = Some(local);
        result
    }
}

pub(super) fn park(ticket: u64) -> Reply {
    // Called with interrupts masked, no SpinGuard and no borrowed Space.
    let base = tls();
    handoff::park();
    let r = {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        require(
            w.mode == Mode::Wait
                && tls() == base
                && base == w.host.r.tls
                && w.host.roots.0 == machine::root()
                && w.effective == w.host.r.id.principal
                && w.stop.saved == 0
                && w.stop.message.is_none(),
        );
        let wait = w.progress.wait.take().unwrap();
        let local = w.host.local.as_mut().unwrap();
        match wait {
            Blocked::Ticket(wait) => wait.deliver(&w.thread, local, ticket),
            Blocked::Notice(sleep) => {
                sleep.deliver(&w.thread, local, w.progress.watch.as_ref().unwrap())
            }
        }
        .unwrap()
    };
    machine::enable_preemption();
    r
}

pub(super) fn service(id: Identity) -> ! {
    let call = |h, m, a, b| machine::invoke(id.invoke_va, INVOKE, h, m, [a, b, 0, 0]);
    let run = |m, a, b| call(id.thread_h, m, a, b);
    let time = || {
        let Reply(0, ns, _) = call(id.space_h, 0x407, 0, 0) else {
            fail("wait clock")
        };
        ns
    };
    let Reply(-16, t, 0) = run(7, 1 | WAIT, 0) else {
        fail("wait restrict")
    };
    let watch = |notify, mask| {
        machine::invoke(
            id.invoke_va,
            INVOKE,
            id.thread_h,
            0x503,
            [t, notify, mask, 0],
        )
    };
    let peek = || call(HINT, 0x702, 0, 0);
    let consume = |seq, mask| call(HINT, 0x703, seq, mask);
    require(watch(HINT, 2) == Reply(0, 0, 0));
    require(watch(HINT, 4) == Reply(0, 0, 0));
    require(run(0x502, t, 0) == Reply::error(AGAIN));
    let deadline = time().checked_add(40_000_000).unwrap();
    if id.principal >= NOTIFY {
        let sleep = |until| machine::invoke(id.invoke_va, INVOKE, HINT, 0x703, [1, 4, until, 0]);
        require(sleep(deadline) == Reply::error(TIMEOUT) && time() >= deadline);
        require(run(0x501, t, 0) == Reply::error(AGAIN) && run(0x502, t, 0) == Reply::error(AGAIN));
        require(peek() == Reply(0, 0, 1) && consume(1, 4) == Reply::error(AGAIN));
        let until = time().checked_add(100_000_000).unwrap();
        require(sleep(until) == Reply(0, 4, 2));
        require(peek() == Reply(0, 0, 2) && consume(2, 4) == Reply::error(AGAIN));
        require(run(0x501, t, 0) == Reply(0, 1, 0));
        require(run(0x502, t, 0) == Reply(0, 0, 0) && run(0x502, t, 0) == Reply::error(STALE));
        require(watch(HINT, 4) == Reply::error(STALE) && peek() == Reply(0, 0, 2));
        let _ = run(0x526, 0, 0);
        fail("notification exit")
    }
    require(run(0x501, t, deadline) == Reply::error(TIMEOUT) && time() >= deadline);
    // The same ticket is still pending. Exercise the query and rejection
    // paths on this permit, keeping the first one focused on registering
    // and parking. The revoked carrier never returns from the first wait.
    require(call(id.notify_h, 1, 0, 0) == Reply(0, 7, 1 | WAIT));
    require(call(HINT, 1, 0, 0) == Reply(0, 7, WAIT | SIGNAL));
    require(watch(id.notify_h, 1) == Reply::error(DENIED));
    require(watch(HINT, 0) == Reply::error(INVALID));
    require(peek() == Reply(0, 0, 1) && consume(1, 4) == Reply::error(AGAIN));
    require(call(id.space_h, 0x501, t, 0) == Reply::error(DENIED));
    require(run(0x501, t, 0) == Reply::error(AGAIN));
    require(run(0x501, t, 1) == Reply::error(TIMEOUT));
    require(run(0x502, t, 0) == Reply::error(AGAIN));
    require(peek() == Reply(0, 0, 1));
    let deadline = time().checked_add(100_000_000).unwrap();
    require(run(0x501, t, deadline) == Reply(0, 1, 0));
    require(peek() == Reply(0, 4, 2));
    require(run(0x501, t, 1) == Reply(0, 1, 0) && peek() == Reply(0, 4, 2));
    // Two post-completion subscriptions to the same bit both advance seq.
    require(watch(HINT, 16) == Reply(0, 0, 0) && watch(HINT, 16) == Reply(0, 0, 0));
    require(peek() == Reply(0, 20, 4));
    require(consume(4, 4) == Reply(0, 4, 4) && peek() == Reply(0, 16, 4));
    require(consume(3, 1) == Reply(0, 0, 4) && consume(4, 16) == Reply(0, 16, 4));
    require(consume(4, 16) == Reply::error(AGAIN));
    require(run(0x502, t, 0) == Reply(0, 0, 0));
    require(watch(HINT, 1) == Reply::error(STALE) && peek() == Reply(0, 0, 4));
    require(
        run(0x501, t, deadline) == Reply::error(STALE) && run(0x502, t, 0) == Reply::error(STALE),
    );
    let _ = run(0x526, 0, 0);
    fail("wait exit")
}

/// IRQs remain masked while moving off-stack and handing the timer to the
/// idle loop. Complete the handoff before logging or doing other boot work.
pub(super) fn capture() -> u64 {
    let (epoch, deadline) = {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        w.host.off_stack = true;
        require(w.mode == Mode::Wait && w.stop.saved != 0 && w.used > 0 && w.used < w.allowance);
        w.stop.charge = Some(w.used);
        let epoch = w.thread.instance();
        let wait = w.progress.wait.as_mut().unwrap();
        match wait {
            Blocked::Ticket(wait) => wait.quiesce(&mut w.thread, &mut w.host),
            Blocked::Notice(sleep) => sleep.quiesce(&mut w.thread, &mut w.host),
        }
        .unwrap();
        require(w.host.blocked.replace(epoch).is_none());
        require(w.thread.permit(epoch, &mut w.host) == Err(STALE));
        require(w.stop.message.take() == Some(epoch.seq));
        let deadline = core::mem::take(&mut w.progress.idle)
            .then(|| w.host.r.boot.clock_scale().ticks_ceil(wait.deadline()));
        (epoch, deadline)
    };
    let slept = deadline
        .map(crate::preempt::sleep_until)
        .unwrap_or_default();
    THREAD.lock().as_mut().unwrap().progress.slept = slept;
    epoch.seq
}

enum Action {
    Timeout,
    Complete,
    Revoke,
}

fn drive(action: Action) -> Result<(), i64> {
    let mut state = THREAD.lock();
    let w = state.as_mut().unwrap();
    let epoch = w.thread.instance();
    let scale = w.host.r.boot.clock_scale();
    let wait = w.progress.wait.as_ref().unwrap();
    let deadline = wait.deadline();
    let ticket = w.progress.ticket.ok_or(STALE)?;
    let notify = matches!(wait, Blocked::Notice(_));
    require(notify == (w.effective >= NOTIFY));
    if let Blocked::Ticket(wait) = wait {
        require(wait.ticket() == ticket);
    }
    require(w.stop.charge == Some(w.used) && w.host.off_stack);
    {
        let c = Caller {
            space: &INITIAL.lock(),
            space_oid: SPACE,
            principal: 1,
            first_root: true,
        };
        let h = w.host.r.handles[0];
        require(w.thread.query(&c, h, 0, &mut [0; 1024]) == Ok((5, epoch.seq)));
        require(w.thread.ready(&c, h, epoch.seq, &mut w.host) == Err(BUSY));
    }
    let before = scale.nanos(machine::ticks());
    require(
        w.wake(
            Instance {
                seq: epoch.seq - 1,
                ..epoch
            },
            before,
        ) == Err(STALE),
    );
    if !matches!(action, Action::Timeout) {
        require(w.wake(epoch, before) == Err(AGAIN));
    }
    if matches!(action, Action::Revoke) {
        w.revoke();
    }
    let local = w.host.local.as_mut().unwrap();
    let watch = w.progress.watch.as_mut().unwrap();
    if matches!(action, Action::Revoke) {
        watch.cancel(local)?;
    }
    if !matches!(action, Action::Timeout) {
        local.complete(w.progress.lease.take().unwrap())?;
    }
    if notify && matches!(action, Action::Revoke) {
        // The owner will not return to Finish after Thread revocation.
        local.finish(w.effective, ticket)?;
        require(local.finish(w.effective, ticket) == Err(STALE));
    }
    let publication = watch.publish(local)?;
    let notice = watch.peek(local)?;
    if matches!(action, Action::Complete) {
        require(publication == Some(2) && notice == Reply(0, if notify { 0 } else { 4 }, 2));
    } else {
        require(publication.is_none() && notice == Reply(0, 0, 1));
    }
    require(watch.publish(local)?.is_none() && watch.peek(local)? == notice);
    let oid = local.lookup(HINT)?.oid;
    let (idle, fired) = w.progress.slept;
    let cutoff = w.progress.cutoff.unwrap();
    let stamp = machine::ticks();
    if stamp >= cutoff {
        log(format_args!(
            "GLENDA:WAIT_EXPIRED principal={} stamp={stamp} cutoff={cutoff} idle={idle} fired={fired}",
            w.effective
        ));
        fail("blocked wall deadline")
    }
    let now = scale.nanos(stamp);
    let result = w.wake(epoch, now);
    let reason = match action {
        Action::Timeout => {
            require(
                ((idle, fired) == (0, 0)
                    || (scale.nanos(idle) < deadline && scale.nanos(fired) >= deadline))
                    && now >= deadline
                    && result == Ok(Reply::error(TIMEOUT)),
            );
            "timeout"
        }
        Action::Complete if notify => {
            require(now < deadline && result == Ok(Reply(0, 4, 2)));
            "signal"
        }
        Action::Complete => {
            require(now < deadline && result == Ok(Reply(0, 1, 0)));
            "complete"
        }
        Action::Revoke => {
            require(now < deadline && result == Err(STALE));
            "revoked"
        }
    };
    require(w.wake(epoch, now) == Err(STALE));
    let record = Record {
        result: result.unwrap_or_else(Reply::error),
        notice,
        oid,
        principal: w.effective,
        blocked: epoch.seq,
        ticket,
        armed: w.progress.armed,
        deadline,
        now,
        cutoff,
        idle,
        fired,
        reason,
        charged: w.used,
        hz: scale.hz(),
        used: scale.nanos(w.used),
        wall: scale.nanos(w.elapsed),
    };
    let slot = usize::from(matches!(action, Action::Complete));
    require(w.progress.records[slot].replace(record).is_none());
    Ok(())
}

// Synchronous serial output between two permits can consume much of the
// original wall deadline. Buffer only the two bounded diagnostic records.
struct Record {
    result: Reply,
    notice: Reply,
    oid: u64,
    principal: u64,
    blocked: u64,
    ticket: u64,
    armed: u64,
    deadline: u64,
    now: u64,
    cutoff: u64,
    idle: u64,
    fired: u64,
    reason: &'static str,
    charged: u64,
    hz: u64,
    used: u64,
    wall: u64,
}

pub(super) fn emit() {
    let (records, principal, final_notice) = {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        let s = w.host.local.as_mut().unwrap();
        let watch = w.progress.watch.take().unwrap();
        require(!watch.pending());
        let final_notice = watch.peek(s).unwrap();
        if w.effective >= NOTIFY {
            require(w.progress.lease.is_none());
            // Probe every slot of the four-entry boot Space. A leaked
            // admission would leave insufficient room for the last pin.
            let mut pins = [0; 4];
            for pin in &mut pins {
                *pin = s.admit(HINT, WAIT).unwrap();
            }
            require(s.admit(HINT, WAIT) == Err(glenda_core::cspace::NO_RESOURCE));
            for pin in pins {
                s.complete(pin).unwrap();
            }
        }
        s.close(HINT).unwrap();
        (
            core::mem::take(&mut w.progress.records),
            w.effective,
            final_notice,
        )
    };
    let wait_name = if principal >= NOTIFY {
        "NOTIFY_WAIT"
    } else {
        "PROGRESS_WAIT"
    };
    for r in records.into_iter().flatten() {
        log(format_args!(
            "GLENDA:NATIVE_SLICE principal={} seq={} run_ns={} wall_ns={}",
            r.principal,
            r.blocked - 1,
            r.used,
            r.wall,
        ));
        log(format_args!(
            "GLENDA:{wait_name} principal={} blocked={} ticket={} armed={} until={} wake={} cutoff={} idle={} fired={} reason={} ticks={} hz={}",
            r.principal,
            r.blocked,
            r.ticket,
            r.armed,
            r.deadline,
            r.now,
            r.cutoff,
            r.idle,
            r.fired,
            r.reason,
            r.charged,
            r.hz,
        ));
        if principal >= NOTIFY {
            log(format_args!(
                "GLENDA:NOTIFY_EDGE principal={} blocked={} ticket={} oid={} bits={} seq={} status={} matched={} observed={}",
                r.principal,
                r.blocked,
                r.ticket,
                r.oid,
                r.notice.1,
                r.notice.2,
                r.result.0,
                r.result.1,
                r.result.2
            ));
            continue;
        }
        log(format_args!(
            "GLENDA:WATCH_EDGE principal={} blocked={} ticket={} oid={} bits={} seq={}",
            r.principal, r.blocked, r.ticket, r.oid, r.notice.1, r.notice.2
        ));
    }
    if principal >= NOTIFY {
        log(format_args!(
            "GLENDA:NOTIFY_EXIT principal={principal} bits={} seq={} pins=0",
            final_notice.1, final_notice.2
        ));
        return;
    }
    log(format_args!(
        "GLENDA:WATCH_EXIT principal={principal} bits={} seq={}",
        final_notice.1, final_notice.2
    ));
}

fn start(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
    ordinal: u64,
) -> Result<(), i64> {
    install(boot, pool, low, ram, Mode::Wait, ordinal, None)?;
    {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        let h = w.host.r.id.thread_h;
        w.reserve_watch()?;
        w.progress.idle = matches!(ordinal, 12 | 14);
        w.progress.lease = Some(w.host.local.as_mut().unwrap().admit(h, SIGNAL)?);
    }
    require(launch(None)? == Some(6));
    Ok(())
}

pub(super) fn run(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
) -> Result<(), i64> {
    pair(boot, pool, low, ram, 12)?;
    pair(boot, pool, low, ram, 14)
}

fn pair(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
    ordinal: u64,
) -> Result<(), i64> {
    start(boot, pool, low, ram, ordinal)?;
    drive(Action::Timeout)?;
    let slept = THREAD.lock().as_ref().unwrap().progress.slept != (0, 0);
    require(launch(None)? == Some(10));
    drive(Action::Complete)?;
    require(launch(None)?.is_none());
    start(boot, pool, low, ram, ordinal + 1)?;
    drive(Action::Revoke)?;
    emit();
    let mut w = THREAD.lock().take().unwrap();
    INSTALLED.store(false, Ordering::Release);
    let old = w.old.take().unwrap();
    require(w.thread.progress(old, &mut w.host) == Ok((0, 0)));
    require(w.thread.progress(old, &mut w.host) == Err(STALE));
    require(w.host.local.is_none() && w.host.entry.is_none() && w.host.roots == (0, 0));
    w.host.r.release()?;
    // A legitimate timeout during the stack switch is not evidence of
    // timed idle. Deliver and drain it normally before rejecting the run.
    if !slept {
        fail("missing timed idle")
    }
    if ordinal == 14 {
        log(format_args!(
            "GLENDA:NOTIFY_DONE slept=1 signalled=1 revoked=1 resumed=2 stale=denied finish=1"
        ));
        return Ok(());
    }
    log(format_args!(
        "GLENDA:PROGRESS_DONE slept=1 ready=1 revoked=1 resumed=2 stale=denied finish=1"
    ));
    Ok(())
}
