//! The Native service bank and its invocation identity have one owner.
//! CPU scheduling, timer preemption and grant collection run outside it.
//! One ready bit transfers one stopped frame to exactly one consumer.
use super::*;
use crate::smp::{
    self,
    native::{self, Grants, Local, Receipt},
};
use core::sync::atomic::{
    AtomicBool, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst},
};
use glenda_core::boot::MAX_CPUS;

static READY: AtomicU64 = AtomicU64::new(0);
static NEW: AtomicU64 = AtomicU64::new(0);
// Only a hint. The wait record, pending reply and live slot remain
// authoritative under SERVICE. No wake calls back onto a service stack.
static SIGNALLED: AtomicU64 = AtomicU64::new(0);
pub(in super::super) fn ready(slot: u64) {
    if native::selected() {
        SIGNALLED.fetch_or(bit(slot), Relaxed);
    }
}
static WAITS: AtomicU64 = AtomicU64::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static POLL: AtomicU64 = AtomicU64::new(0);
static LEFT: AtomicUsize = AtomicUsize::new(0);
static STATUS: AtomicU64 = AtomicU64::new(0);
static SERVICE: Mutex<()> = Mutex::new(());
static INIT: Once<()> = Once::new();
#[repr(align(128))]
struct Idle {
    armed: AtomicBool,
    epoch: AtomicU64,
}
static SLEEP: [Idle; MAX_CPUS] = [const {
    Idle {
        armed: AtomicBool::new(false),
        epoch: AtomicU64::new(0),
    }
}; MAX_CPUS];
static JOBS: [Mutex<Option<Job>>; LIMIT] = [const { Mutex::new(None) }; LIMIT];
#[derive(Clone, Copy)]
struct Job {
    tid: u64,
    task: u64,
    root: u64,
    frame: Frame,
}
fn bit(slot: u64) -> u64 {
    1 << (slot - 1)
}
pub(super) fn created(slot: u64) {
    if native::selected() {
        NEW.fetch_or(bit(slot), Relaxed);
    }
}
// With the gate closed no CPU can still hold an execution lease. An
// outstanding syscall receipt must separately match the logical generation.
pub(super) fn withdraw(slot: u64) {
    if native::selected() {
        READY.fetch_and(!bit(slot), AcqRel);
        NEW.fetch_and(!bit(slot), Relaxed);
        WAITS.fetch_and(!bit(slot), Relaxed);
        SIGNALLED.fetch_and(!bit(slot), Relaxed);
        *JOBS[slot as usize - 1].lock() = None;
    }
}

fn put(slot: u64, job: Job) {
    let mut entry = JOBS[slot as usize - 1].lock();
    if entry.replace(job).is_some() || READY.fetch_or(bit(slot), SeqCst) & bit(slot) != 0 {
        fail("Native duplicate runnable thread")
    }
}
fn take(cursor: &mut u32) -> Option<(u64, Job)> {
    let mut ready = READY.load(Acquire);
    while ready != 0 {
        let i = (*cursor + ready.rotate_right(*cursor).trailing_zeros()) % 64;
        match READY.compare_exchange_weak(ready, ready & !(1 << i), AcqRel, Acquire) {
            Ok(_) => {
                *cursor = (i + 1) % 64;
                let job = JOBS[i as usize]
                    .lock()
                    .take()
                    .unwrap_or_else(|| fail("Native missing ready frame"));
                return Some((1 + i as u64, job));
            }
            Err(actual) => ready = actual,
        }
    }
    None
}

// The following service-side routines hold SERVICE. They never wait on
// an execution lease while a job buffer is borrowed.
fn publish(slot: u64) {
    let t = thread(slot);
    if !matches!(t.state, STARTED | EXITING) {
        return;
    }
    if t.pending != 0 {
        WAITS.fetch_or(bit(slot), Release);
        return;
    }
    let root = process::task(t.task).as_ref().unwrap().address.root;
    put(
        slot,
        Job {
            tid: t.info[0],
            task: t.task,
            root,
            frame: t.frame,
        },
    );
}
fn poll(app: &Process, mask: u64) {
    let mut waits = WAITS.load(Relaxed) & mask;
    while waits != 0 {
        let slot = 1 + waits.trailing_zeros() as u64;
        waits &= waits - 1;
        let id = thread(slot).pending;
        if id != 0 {
            bind(slot);
            if !wake(app, slot, id) || !resume_batch(app, slot) {
                continue;
            }
        }
        WAITS.fetch_and(!bit(slot), Relaxed);
        publish(slot);
    }
}
fn notify(app: &Process, cpu: usize, all: bool) {
    let mut others = READY.load(SeqCst).count_ones().saturating_sub(1);
    for c in app.boot.cpus().filter(|c| c.flags & 2 != 0) {
        if !all && others == 0 {
            break;
        }
        let index = c.index as usize;
        if index != cpu && SLEEP[index].armed.swap(false, SeqCst) {
            smp::kick(index).unwrap_or_else(|e| fail(e));
            others = others.saturating_sub(1);
        }
    }
}
#[derive(Clone, Copy)]
struct Run {
    cpu: usize,
    tid: u64,
    start: u64,
    end: u64,
}
const EMPTY: Run = Run {
    cpu: 0,
    tid: 0,
    start: 0,
    end: 0,
};
#[derive(Clone, Copy)]
struct Stats {
    idle_waiters: u32,
    calls: u64,
    timers: u64,
    overlap: u64,
    pair: [Run; 2],
}
#[repr(align(128))]
struct Lane {
    last: Mutex<Run>,
    totals: Mutex<Stats>,
}
static LANES: [Lane; MAX_CPUS] = [const {
    Lane {
        last: Mutex::new(EMPTY),
        totals: Mutex::new(Stats {
            idle_waiters: 0,
            calls: 0,
            timers: 0,
            overlap: 0,
            pair: [EMPTY; 2],
        }),
    }
}; MAX_CPUS];
impl Stats {
    fn record(&mut self, app: &Process, cpu: usize, tid: u64, r: &Receipt) {
        let here = Run {
            cpu,
            tid,
            start: r.start,
            end: r.end,
        };
        *LANES[cpu].last.lock() = here;
        match r.trap {
            Trap::Syscall => self.calls += 1,
            Trap::Timer if !r.kicked => self.timers += 1,
            _ => {}
        }
        if r.end.saturating_sub(r.start) <= self.overlap {
            return;
        }
        for c in app
            .boot
            .cpus()
            .filter(|c| c.flags & 2 != 0 && c.index as usize != cpu)
        {
            let Some(last) = LANES[c.index as usize].last.try_lock() else {
                continue;
            };
            let x = *last;
            if x.tid != tid {
                let overlap = x.end.min(r.end).saturating_sub(x.start.max(r.start));
                if overlap > self.overlap {
                    self.overlap = overlap;
                    self.pair = [x, here];
                }
            }
        }
    }
}
// Odd epochs bracket entry to the local idle primitive. Two identical
// scans exclude wake-and-reentry between observations. Only consider a
// new high-water mark for pending replies, never poll all CPUs on traps.
fn idle_waiters(app: &Process, peak: u32) -> u32 {
    let mask = WAITS.load(SeqCst);
    if mask.count_ones() <= peak {
        return peak;
    }
    let mut sampled = [0; MAX_CPUS];
    let online = || {
        app.boot
            .cpus()
            .filter(|c| c.flags & 2 != 0)
            .map(|c| c.index as usize)
    };
    for index in online() {
        sampled[index] = SLEEP[index].epoch.load(SeqCst);
        if sampled[index] & 1 == 0 {
            return peak;
        }
    }
    if READY.load(SeqCst) != 0
        || WAITS.load(SeqCst) != mask
        || online().any(|i| SLEEP[i].epoch.load(SeqCst) != sampled[i])
    {
        return peak;
    }
    mask.count_ones()
}

fn report(app: &Process) {
    let mut idle_waiters = 0;
    let mut best = *LANES[0].totals.lock();
    for c in app.boot.cpus().filter(|c| c.flags & 2 != 0) {
        let cpu = c.index as usize;
        let s = *LANES[cpu].totals.lock();
        idle_waiters = idle_waiters.max(s.idle_waiters);
        if s.overlap > best.overlap {
            best = s
        }
        let (idle, ipi) = smp::kick_counts(cpu);
        log(format_args!(
            "GLENDA:NATIVE_CPU cpu={cpu} calls={} timers={} idle={idle} ipi={ipi}",
            s.calls, s.timers
        ))
    }
    log(format_args!(
        "GLENDA:NATIVE_WAIT all_idle_pending={idle_waiters}"
    ));
    let [a, b] = best.pair;
    log(format_args!(
        "GLENDA:NATIVE_SMP hz={} overlap={} a={},{},{},{} b={},{},{},{}",
        app.boot.clock_hz(),
        best.overlap,
        a.cpu,
        a.tid,
        a.start,
        a.end,
        b.cpu,
        b.tid,
        b.start,
        b.end
    ))
}
fn bind(slot: u64) {
    let t = thread(slot);
    CURRENT.store(slot, Ordering::Relaxed);
    PID.store(t.task, Ordering::Relaxed);
    resident::bind(t.task, slot, t.parent).unwrap_or_else(|e| fail(e));
}
fn service(app: &Process, cpu: usize, slot: u64, job: Job, r: Receipt, aliases: &mut u64) {
    let _guard = SERVICE.lock();
    if STOP.load(Acquire) {
        return;
    }
    memory::refresh(aliases);
    let Job {
        tid,
        task,
        root,
        mut frame,
    } = job;
    {
        let t = thread(slot);
        if t.task != task || t.info[0] != tid || t.state == REAPED {
            return;
        }
    }
    bind(slot);
    if process::root() != root {
        fail("Native stale root")
    }
    match r.trap {
        Trap::Syscall => {
            let first = OPERATIONS.load(Ordering::Relaxed);
            dispatch(app, &mut frame);
            let end = OPERATIONS.load(Ordering::Relaxed);
            if crate::platform::show_details() && end > first && first < 3000 {
                log(format_args!(
                    "native dispatch cpu={cpu} pid={task} tid={tid} from={first} to={end}"
                ));
            }
        }
        fault => {
            log(format_args!(
                "native fault tid={tid} pc={:#x} sp={:#x} {fault:?}",
                frame.pc,
                frame.sp()
            ));
            let sig = if matches!(fault, Trap::Fault { .. }) {
                11
            } else {
                4
            };
            EXIT.store(SIGNAL_EXIT | sig, Ordering::Release);
        }
    }
    let status = EXIT.swap(u64::MAX, Ordering::AcqRel);
    if status != u64::MAX {
        native::drain();
        if let Some(code) = reap(app, status) {
            STATUS.store(code, Relaxed);
            STOP.store(true, SeqCst);
            notify(app, cpu, true);
            return;
        }
    } else {
        process::commit(&mut frame).unwrap_or_else(|e| fail(e));
        thread(slot).frame = frame;
        publish(slot);
    }
    let mut added = NEW.swap(0, Relaxed);
    while added != 0 {
        publish(1 + added.trailing_zeros() as u64);
        added &= added - 1;
    }
    if SIGNALLED.load(Relaxed) != 0 {
        poll(app, SIGNALLED.swap(0, Relaxed));
    }
    memory::detach();
    native::reopen();
    notify(app, cpu, false);
}

pub(super) fn worker(cpu: usize, count: usize) {
    let app = PROCESS.get().unwrap();
    let hz = app.boot.clock_hz();
    let mut local = Local::default();
    let mut grants = Grants::new();
    let mut cursor = (cpu % LIMIT) as u32;
    let mut aliases = 0;
    let mut stats = *LANES[cpu].totals.lock();
    INIT.call_once(|| publish(1));
    while !STOP.load(Acquire) {
        // A bounded polling interval is needed for devices and timed waits.
        // At most one CPU takes the service gate for a periodic poll.
        if WAITS.load(Acquire) != 0 {
            let now = machine::ticks();
            let deadline = POLL.load(Relaxed);
            let due = deadline <= now
                && POLL
                    .compare_exchange(deadline, now + hz / 1000, AcqRel, Relaxed)
                    .is_ok();
            if due || SIGNALLED.load(Relaxed) != 0 {
                let _guard = SERVICE.lock();
                if STOP.load(Acquire) {
                    break;
                }
                memory::refresh(&mut aliases);
                let signals = SIGNALLED.swap(0, Relaxed);
                poll(app, if due { u64::MAX } else { signals });
                // A resumed suffix may have edited a mapping.
                memory::detach();
                native::reopen();
                notify(app, cpu, false);
            }
        }
        if READY.load(Acquire) == 0 {
            SLEEP[cpu].armed.store(true, SeqCst);
            if READY.load(SeqCst) == 0 && !STOP.load(SeqCst) {
                SLEEP[cpu].epoch.fetch_add(1, SeqCst);
                stats.idle_waiters = idle_waiters(app, stats.idle_waiters);
                smp::idle(cpu, machine::ticks() + hz / 1000).unwrap_or_else(|e| fail(e));
                SLEEP[cpu].epoch.fetch_add(1, SeqCst);
            }
            SLEEP[cpu].armed.store(false, SeqCst);
            continue;
        }
        let Some(lease) = native::borrow(cpu) else {
            core::hint::spin_loop();
            continue;
        };
        let Some((slot, mut job)) = take(&mut cursor) else {
            continue;
        };
        let grant = grants.issue(
            slot as usize,
            job.tid,
            job.root,
            cpu,
            machine::ticks() + hz / 100,
        );
        let r = local
            .run(&lease, &grant, &mut job.frame)
            .unwrap_or_else(|e| fail(e));
        grants.collect(grant, &r);
        let timer = matches!(r.trap, Trap::Timer);
        if timer {
            put(slot, job)
        }
        drop(lease);
        stats.record(app, cpu, job.tid, &r);
        if !timer {
            service(app, cpu, slot, job, r, &mut aliases)
        }
    }
    // Join any outstanding sender before allowing this CPU to leave.
    let _guard = SERVICE.lock();
    *LANES[cpu].totals.lock() = stats;
    if LEFT.fetch_add(1, AcqRel) + 1 == count {
        report(app);
        finish(STATUS.load(Acquire))
    }
}
