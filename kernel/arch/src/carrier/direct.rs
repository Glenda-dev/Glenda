//! Two approved software instances, one boot CPU and one fresh endpoint.
//! The scheduler alone supplies both protected execution records. No
//! service stack pointer, control page or Call/Short record is transferred.
use super::*;
use glenda_core::carrier::dispatch::{Dispatch, Party, REQUESTS, Session};
use glenda_module::Image;

static ROUTE: Mutex<Option<Dispatch>> = Mutex::new(None);

impl Worker {
    fn party(&mut self) -> Party<'_> {
        Party {
            thread: &self.thread,
            space: self.host.local.as_mut().unwrap(),
        }
    }
}

fn current<T>(mode: Mode, f: impl FnOnce(&mut Worker, &mut Dispatch) -> T) -> T {
    machine::disable_preemption();
    let value = {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        let now = machine::ticks();
        require(
            ACTIVE.load(Ordering::Acquire)
                && w.mode == mode
                && w.host.roots.0 == machine::root()
                && !w.host.off_stack
                && tls() == w.host.r.tls
                && w.host.deadline > now
                && now
                    .checked_sub(w.start)
                    .and_then(|v| w.used.checked_add(v))
                    .is_some_and(|v| v < w.allowance)
                && word(w.host.r.rx, 24) == 1,
        );
        let mut route = ROUTE.lock();
        f(w, route.as_mut().unwrap())
    };
    machine::enable_preemption();
    value
}

pub(super) fn image() -> Image {
    machine::disable_preemption();
    let result = {
        let state = THREAD.lock();
        let image = state.as_ref().unwrap().host.image.as_ref().unwrap();
        Image {
            entry: image.entry,
            name: image.name,
            segments: image.segments.clone(),
        }
    };
    machine::enable_preemption();
    result
}

pub(crate) fn barrier() {
    require(handoff::pause(0) == 0);
}

pub(crate) fn receive(round: u64) -> Option<u64> {
    let wait = round + 1;
    let session = current(Mode::Receiver, |w, d| {
        if round == 1 {
            d.post(w.party(), 1).unwrap();
            require(d.post(w.party(), 2) == Err(BUSY));
            d.withdraw(w.party(), 1).unwrap();
            require(d.post(w.party(), 1) == Err(STALE));
        } else {
            require(d.drained() && d.post(w.party(), wait - 1) == Err(STALE));
        }
        d.post(w.party(), wait).unwrap();
        d.session()
    });
    require(handoff::pause(round) == 0);
    let input = current(Mode::Receiver, |w, d| {
        require(
            d.session() == session
                && session.protocol == glenda_core::carrier::dispatch::PROTOCOL
                && session.method == 1,
        );
        require(d.withdraw(w.party(), wait) == Err(STALE));
        require(d.take(w.party(), session, wait - 1) == Err(STALE));
        if round == 2 {
            require(d.take(w.party(), session, wait) == Err(STALE));
            d.acknowledge_cancel(w.party(), session, wait).unwrap();
            require(d.acknowledge_cancel(w.party(), session, wait) == Err(STALE));
            require(d.reply(w.party(), wait, 99) == Err(STALE));
            return None;
        }
        require(d.acknowledge_cancel(w.party(), session, wait) == Err(STALE));
        let input = d.take(w.party(), session, wait).unwrap();
        require(d.take(w.party(), session, wait) == Err(STALE));
        let sender = handoff::SENDER.lock();
        let a = sender.as_ref().unwrap();
        let old = a.thread.instance();
        require(
            a.mode == Mode::Sender
                && a.host.off_stack
                && a.stop.saved != 0
                && input.principal == a.host.r.id.principal
                && input.partition == w.host.r.id.partition
                && input.thread == old.oid
                && input.execution == old.generation
                && input.tag == 0
                && input.epoch == 1
                && input.serial == round,
        );
        Some(input.input)
    });
    if round == 4 {
        // Keep the scalar on B's stack, with all scheduler locks released.
        require(input == Some(43) && handoff::pause(round) == 0);
    }
    input
}

pub(crate) fn reply(round: u64, value: u64) {
    current(Mode::Receiver, |w, d| {
        d.reply(w.party(), round + 1, value).unwrap();
        require(d.reply(w.party(), round + 1, 99) == Err(STALE));
    });
}

pub(crate) fn request(round: u64, wait: u64, value: u64) -> Option<u64> {
    require(wait == 2 * round);
    current(Mode::Sender, |w, d| {
        let mut parked = handoff::PARKED.lock();
        let b = parked.as_mut().unwrap();
        require(b.mode == Mode::Receiver && b.stop.saved != 0 && b.host.off_stack);
        let session = d.session();
        let stale = Session {
            generation: session.generation + 1,
            ..session
        };
        let now = machine::ticks();
        require(d.send(w.party(), b.party(), stale.submission(wait, value, 0), now) == Err(STALE));
        require(
            d.send(
                w.party(),
                b.party(),
                session.submission(wait, value, now),
                now,
            ) == Err(-12),
        );
        d.send(
            w.party(),
            b.party(),
            session.submission(wait, value, 0),
            machine::ticks(),
        )
        .unwrap();
        require(
            d.send(
                w.party(),
                b.party(),
                session.submission(wait + 1, 99, 0),
                machine::ticks(),
            ) == Err(BUSY),
        );
        require(d.reply(w.party(), round + 1, 99) == Err(STALE));
        require(d.cancel(w.party(), wait - 1) == Err(STALE));
        require(d.abandon(w.party(), wait) == Err(STALE));
        if round == 2 {
            d.cancel(w.party(), wait).unwrap();
            require(d.cancel(w.party(), wait) == Err(STALE));
            require(d.collect_cancelled(w.party(), wait) == Err(STALE));
        }
    });
    require(handoff::pause(round) == 0);
    current(Mode::Sender, |w, d| {
        require(d.collect(w.party(), wait - 1) == Err(STALE));
        require(d.cancel(w.party(), wait) == Err(STALE));
        if round == 4 {
            require(d.abandon(w.party(), wait - 1) == Err(STALE));
            d.abandon(w.party(), wait).unwrap();
            require(
                !d.drained()
                    && d.abandon(w.party(), wait) == Err(STALE)
                    && d.collect_abandoned(w.party(), wait) == Err(STALE),
            );
            return None;
        }
        let result = if round == 2 {
            d.collect_cancelled(w.party(), wait).unwrap();
            None
        } else {
            Some(d.collect(w.party(), wait).unwrap())
        };
        require(
            d.drained()
                && d.collect(w.party(), wait) == Err(STALE)
                && d.collect_cancelled(w.party(), wait) == Err(STALE),
        );
        result
    })
}

/// A has retired the Go wait. Only the runtime remains to collect B's
/// completion, which carries no value back into the task table.
pub(crate) fn collect_abandoned(wait: u64) {
    require(wait == 8 && handoff::pause(4) == 0);
    current(Mode::Sender, |w, d| {
        require(
            d.collect(w.party(), wait) == Err(STALE)
                && d.collect_cancelled(w.party(), wait) == Err(STALE)
                && d.collect_abandoned(w.party(), wait - 1) == Err(STALE),
        );
        d.collect_abandoned(w.party(), wait).unwrap();
        require(d.drained() && d.collect_abandoned(w.party(), wait) == Err(STALE));
    });
}

pub(crate) fn run(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
    a: Image,
    b: Image,
) -> Result<(), i64> {
    let half = pool.bytes / 2;
    let first = Memory {
        bytes: half,
        ..pool
    };
    let second = Memory {
        va: pool.va + half,
        pa: pool.pa + half,
        bytes: half,
        ..pool
    };
    install(boot, first, low, ram, Mode::Sender, 7, Some(a))?;
    INSTALLED.store(false, Ordering::Release);
    let mut sender = THREAD.lock().take().unwrap();
    install(boot, second, low, ram, Mode::Receiver, 8, Some(b))?;
    {
        let mut state = THREAD.lock();
        let receiver = state.as_mut().unwrap();
        let h = [sender.host.r.handles[1], receiver.host.r.handles[1]];
        let mut manager = INITIAL.lock();
        let route = Dispatch::bind(&mut manager, h, sender.party(), receiver.party())?;
        require(
            Dispatch::bind(&mut manager, h, sender.party(), receiver.party()).err() == Some(BUSY),
        );
        require(ROUTE.lock().replace(route).is_none());
    }
    require(launch(None)? == Some(1));
    require(THREAD.lock().replace(sender).is_none());
    INSTALLED.store(true, Ordering::Release);
    require(launch(None)? == Some(1));
    for round in 2..=REQUESTS {
        handoff::dispatch_turn(Some(0))?;
        handoff::dispatch_turn(Some(round))?;
    }
    // B claims and pauses, then A abandons and retires its suspended wait.
    handoff::dispatch_turn(Some(4))?;
    handoff::dispatch_turn(None)?;
    require(ROUTE.lock().take().unwrap().drained());
    log(format_args!(
        "GLENDA:NATIVE_DISPATCH binding=1 threads=2 receive=3 reply=3 collect=4 cancel=1 abandon=1 pins=0"
    ));
    Ok(())
}
