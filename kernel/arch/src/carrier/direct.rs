//! Two approved software instances, one boot CPU and one fresh endpoint.
//! The scheduler alone supplies both protected execution records. No
//! service stack pointer, control page or Call/Short record is transferred.
use super::*;
use glenda_core::carrier::dispatch::{Dispatch, Party, Session};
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

pub(crate) fn receive() -> u64 {
    let session = current(Mode::Receiver, |w, d| {
        d.post(w.party(), 1).unwrap();
        require(d.post(w.party(), 2) == Err(BUSY));
        d.withdraw(w.party(), 1).unwrap();
        require(d.post(w.party(), 1) == Err(STALE));
        d.post(w.party(), 2).unwrap();
        d.session()
    });
    require(handoff::pause(0) == 0);
    current(Mode::Receiver, |w, d| {
        require(
            d.session() == session
                && session.protocol == glenda_core::carrier::dispatch::PROTOCOL
                && session.method == 1,
        );
        require(d.withdraw(w.party(), 2) == Err(STALE));
        let input = d.take(w.party(), session, 2).unwrap();
        require(d.take(w.party(), session, 2) == Err(STALE));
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
                && input.serial == 1,
        );
        input.input
    })
}

pub(crate) fn reply(value: u64) {
    current(Mode::Receiver, |w, d| {
        d.reply(w.party(), 2, value).unwrap();
        require(d.reply(w.party(), 2, 99) == Err(STALE));
    });
}

pub(crate) fn request(value: u64) -> u64 {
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
        require(d.send(w.party(), b.party(), stale.submission(1, value, 0), now) == Err(STALE));
        require(d.send(w.party(), b.party(), session.submission(1, value, now), now) == Err(-12));
        d.send(
            w.party(),
            b.party(),
            session.submission(1, value, 0),
            machine::ticks(),
        )
        .unwrap();
        require(
            d.send(
                w.party(),
                b.party(),
                session.submission(2, 99, 0),
                machine::ticks(),
            ) == Err(BUSY),
        );
        require(d.reply(w.party(), 2, 99) == Err(STALE));
    });
    require(handoff::pause(0) == 0);
    current(Mode::Sender, |w, d| {
        require(d.collect(w.party(), 2) == Err(STALE));
        let result = d.collect(w.party(), 1).unwrap();
        require(d.collect(w.party(), 1) == Err(STALE));
        result
    })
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
    require(launch(None)? == Some(0));
    require(THREAD.lock().replace(sender).is_none());
    INSTALLED.store(true, Ordering::Release);
    require(launch(None)? == Some(0));
    handoff::resume(0)?;
    handoff::resume_sender()?;
    require(ROUTE.lock().take().unwrap().drained());
    log(format_args!(
        "GLENDA:NATIVE_DISPATCH binding=1 threads=2 receive=1 reply=1 collect=1 result=53"
    ));
    Ok(())
}
