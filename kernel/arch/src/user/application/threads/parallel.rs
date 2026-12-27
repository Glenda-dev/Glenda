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
// Any idle CPU may hold the fallback alarm for timed and device waits.
// A producer with a ready job reserves another sleeper if no alarm is held.
mod clock;
mod deadlines;
mod gate;
mod queue;
mod quiet;
mod resume;
static WAITERS: resume::Waiters = resume::Waiters::new();
mod terminal;
mod wake_claim;
static TERMINAL: terminal::Terminal = terminal::Terminal::new();
static ANSWERS: quiet::Answers<LIMIT> = quiet::Answers::new();
fn checked() -> bool {
    INIT.get()
        .is_some_and(|p| matches!(p.queue, queue::Policy::Checked | queue::Policy::AckOnly))
}
pub(in super::super) fn before_process(op: u64, slot: u64) -> Option<u64> {
    if checked() {
        ANSWERS.before(op, slot)
    } else {
        None
    }
}
pub(in super::super) fn after_process(odd: u64) {
    ANSWERS.after(odd);
}
pub(in super::super) fn delivery_revision() -> u64 {
    if checked() { ANSWERS.revision() } else { 0 }
}
pub(in super::super) fn empty_delivery(slot: u64, logical: u64, revision: u64) {
    ANSWERS.empty(slot, logical, revision);
}
static QUEUE: Mutex<deadlines::Deadlines> = Mutex::new(deadlines::Deadlines::new());
static ALARM: AtomicUsize = AtomicUsize::new(MAX_CPUS);
static PROGRAMMED: AtomicU64 = AtomicU64::new(u64::MAX);
static PREVIOUS: AtomicUsize = AtomicUsize::new(MAX_CPUS);
static EARLIER: AtomicU64 = AtomicU64::new(0);
static POLL: AtomicU64 = AtomicU64::new(u64::MAX);
static POLLING: AtomicBool = AtomicBool::new(false);
fn schedule(slot: u64, at: u64) {
    if at == u64::MAX && !needs_alarm() {
        return;
    }
    let mut q = QUEUE.lock();
    q.set(slot as usize - 1, at);
    POLL.store(q.next(), SeqCst);
}
fn arm_wait(slot: u64) {
    let at = match resident::alarm_ns(slot) {
        v @ (0 | u64::MAX) => v,
        ns => PROCESS
            .get()
            .unwrap()
            .boot
            .clock_scale()
            .ticks_ceil(ns)
            .clamp(1, u64::MAX - 1),
    };
    schedule(slot, at);
}
fn needs_alarm() -> bool {
    POLL.load(SeqCst) != u64::MAX
}
static LEFT: AtomicUsize = AtomicUsize::new(0);
static STATUS: AtomicU64 = AtomicU64::new(0);
static SERVICE: Mutex<()> = Mutex::new(());
static TURNS: gate::Queue<MAX_CPUS> = gate::Queue::new();
// A persistent node never reaches the exit summary. Arm one sample only
// for the signed cluster profile. SERVICE orders it against console writes.
static LIVE_HZ: AtomicU64 = AtomicU64::new(0);
struct Settings {
    hint: bool,
    queue: queue::Policy,
    detail: bool,
    local_clock: bool,
    resume: bool,
    service: Option<gate::Policy>,
}
static INIT: Once<Settings> = Once::new();
pub(super) fn sampling() -> bool {
    INIT.get().is_some_and(|settings| settings.detail)
}
// Advisory only. A hint never grants ownership. READY and the frame
// under JOBS remain the sole execution handoff in both policies.
static HINTS: AtomicU64 = AtomicU64::new(0);
fn policy() -> bool {
    let mut selected = None;
    for token in crate::platform::options().text.split_ascii_whitespace() {
        if let Some(value) = token.strip_prefix("glenda.native.wake=") {
            if selected.is_some() {
                fail("duplicate Native wake policy")
            }
            selected = Some(match value {
                "round" => false,
                "hint" => true,
                _ => fail("invalid Native wake policy"),
            });
        }
    }
    selected.unwrap_or(false)
}
fn hinted() -> bool {
    INIT.get().is_some_and(|p| p.hint)
}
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
        if hinted() {
            HINTS.fetch_and(!bit(slot), Relaxed);
        }
        WAITS.fetch_and(!bit(slot), Relaxed);
        schedule(slot, u64::MAX);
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
fn take(cursor: &mut u32, hint: bool, stats: &mut Stats) -> Option<(u64, Job)> {
    let mut ready = READY.load(Acquire);
    while ready != 0 {
        let next = |mask: u64| (*cursor + mask.rotate_right(*cursor).trailing_zeros()) % 64;
        let normal = next(ready);
        let preferred = if hint && !stats.defer {
            stats.probes += 1;
            HINTS.load(Relaxed) & ready
        } else {
            0
        };
        let i = if preferred == 0 {
            normal
        } else {
            next(preferred)
        };
        match READY.compare_exchange_weak(ready, ready & !(1 << i), AcqRel, Acquire) {
            Ok(_) => {
                // A changed choice spends this CPU's one preference.
                // Keep the original cursor for the mandatory normal turn.
                stats.defer = i != normal;
                if stats.defer {
                    stats.changed += 1;
                } else {
                    *cursor = (i + 1) % 64;
                }
                if hint {
                    stats.clears += 1;
                    if HINTS.fetch_and(!(1 << i), Relaxed) & (1 << i) != 0 {
                        stats.claimed += 1;
                    }
                }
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
    publish_awake(slot, false)
}
fn publish_awake(slot: u64, woken: bool) {
    let t = thread(slot);
    if !matches!(t.state, STARTED | EXITING) {
        return;
    }
    if t.pending != 0 {
        arm_wait(slot);
        WAITS.fetch_or(bit(slot), Release);
        return;
    }
    if woken && hinted() {
        HINTS.fetch_or(bit(slot), Relaxed);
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
            if !wake(app, slot, id) {
                continue;
            }
            if !resume_batch(app, slot) {
                arm_wait(slot);
                continue;
            }
        }
        WAITS.fetch_and(!bit(slot), Relaxed);
        schedule(slot, u64::MAX);
        publish_awake(slot, true);
    }
}
// Only the producer consumes wake hints. A resumed batch may wake
// another waiter; keep the gate bounded and leave overflow to the alarm.
fn service_wakes(app: &Process) {
    for _ in 0..LIMIT {
        if SIGNALLED.load(Relaxed) == 0 {
            return;
        }
        poll(app, SIGNALLED.swap(0, Relaxed));
    }
    let mut remaining = SIGNALLED.load(Relaxed) & WAITS.load(Relaxed);
    while remaining != 0 {
        schedule(1 + u64::from(remaining.trailing_zeros()), 0);
        remaining &= remaining - 1;
    }
}

fn notify(app: &Process, cpu: usize, all: bool) {
    let reserve = u32::from(needs_alarm() && ALARM.load(SeqCst) == MAX_CPUS);
    // Cancel an obsolete alarm, even if the publisher will take
    // the only ready job itself. A pending kick covers the arm-to-IRQ gap.
    let owner = ALARM.load(SeqCst);
    let at = POLL.load(SeqCst);
    let armed = PROGRAMMED.load(SeqCst);
    if !all
        && owner != cpu
        && owner != MAX_CPUS
        && armed != at
        && SLEEP[owner].armed.swap(false, SeqCst)
    {
        if at < armed && armed != u64::MAX {
            EARLIER.fetch_add(1, Relaxed);
        }
        smp::kick(owner).unwrap_or_else(|e| fail(e));
    }
    let mut others = (READY.load(SeqCst).count_ones() + reserve).saturating_sub(1);
    for c in app.boot.cpus().filter(|c| c.flags & 2 != 0) {
        if !all && others == 0 {
            break;
        }
        let index = c.index as usize;
        if index == cpu {
            continue;
        }
        let flag = &SLEEP[index].armed;
        let claimed = if all {
            flag.swap(false, SeqCst)
        } else {
            wake_claim::claim(flag)
        };
        if claimed {
            smp::kick(index).unwrap_or_else(|e| fail(e));
            others = others.saturating_sub(1);
        }
    }
}
mod overlap;
use overlap::{EMPTY, Run};
static SAMPLES: overlap::Samples = overlap::Samples::new();
static HISTORY: overlap::History<LIMIT> = overlap::History::new();

#[derive(Clone, Copy)]
struct Stats {
    queues: queue::Stats,
    resumes: resume::Counts,
    service: ServiceStats,
    admission: gate::Counts,
    migrations: u64,
    defer: bool,
    probes: u64,
    clears: u64,
    claimed: u64,
    changed: u64,
    alarms: u64,
    notifications: u64,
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
            queues: queue::Stats::ZERO,
            resumes: resume::Counts::ZERO,
            service: ServiceStats::EMPTY,
            admission: gate::Counts::ZERO,
            migrations: 0,
            defer: false,
            probes: 0,
            clears: 0,
            claimed: 0,
            changed: 0,
            alarms: 0,
            notifications: 0,
            idle_waiters: 0,
            calls: 0,
            timers: 0,
            overlap: 0,
            pair: [EMPTY; 2],
        }),
    }
}; MAX_CPUS];
impl Stats {
    fn record(&mut self, app: &Process, cpu: usize, tid: u64, r: &Receipt, detail: bool) {
        let here = Run {
            cpu,
            tid,
            start: r.start,
            end: r.end,
        };
        if detail && !HISTORY.record(here) {
            SAMPLES.missed();
        }
        *LANES[cpu].last.lock() = here;
        match r.trap {
            Trap::Syscall => self.calls += 1,
            Trap::Timer if !r.kicked => self.timers += 1,
            _ => {}
        }
        if !detail && r.end.saturating_sub(r.start) <= self.overlap {
            return;
        }
        for c in app
            .boot
            .cpus()
            .filter(|c| c.flags & 2 != 0 && c.index as usize != cpu)
        {
            let Some(last) = LANES[c.index as usize].last.try_lock() else {
                if detail {
                    SAMPLES.missed();
                }
                continue;
            };
            let x = *last;
            drop(last);
            if x.tid != tid {
                let overlap = x.overlap(here);
                if detail && overlap != 0 {
                    SAMPLES.observe(x, here);
                }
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

fn report(app: &Process, detail: bool) {
    if detail {
        let recorded = HISTORY.visit(|r| {
            log(format_args!(
                "GLENDA:NATIVE_SPAN cpu={} tid={} start={} end={} begin_ns={} end_ns={}",
                r.cpu,
                r.tid,
                r.start,
                r.end,
                app.boot.now_ns(r.start),
                app.boot.now_ns(r.end)
            ));
        });
        log(format_args!("GLENDA:NATIVE_SPANS count={recorded}"));
        let (count, busy, full) = SAMPLES.visit(|a, b| {
            log(format_args!(
                "GLENDA:NATIVE_PAIR overlap={} a={},{},{},{} b={},{},{},{} a_ns={},{} b_ns={},{}",
                a.overlap(b),
                a.cpu,
                a.tid,
                a.start,
                a.end,
                b.cpu,
                b.tid,
                b.start,
                b.end,
                app.boot.now_ns(a.start),
                app.boot.now_ns(a.end),
                app.boot.now_ns(b.start),
                app.boot.now_ns(b.end),
            ));
        });
        log(format_args!(
            "GLENDA:NATIVE_PAIRS count={count} busy={busy} full={full}"
        ));
    }
    let mut idle_waiters = 0;
    let mut moves = 0;
    let (mut probes, mut clears, mut claimed, mut changed) = (0, 0, 0, 0);
    let (mut alarms, mut notifications) = (0, 0);
    let mut best = *LANES[0].totals.lock();
    for c in app.boot.cpus().filter(|c| c.flags & 2 != 0) {
        let cpu = c.index as usize;
        let s = *LANES[cpu].totals.lock();
        moves += s.migrations;
        s.queues.report(cpu);
        if INIT.get().unwrap().resume {
            let r = s.resumes;
            log(format_args!(
                "GLENDA:NATIVE_RESUME cpu={cpu} resumed={} limit={} ready={} service={} due={} interrupted={}",
                r.resumed, r.limit, r.ready, r.service, r.due, r.interrupted
            ));
        }
        let d = s.service;
        if app.go_smp {
            let (tid, method, published) = d.inflight;
            log(format_args!(
                "GLENDA:NATIVE_INFLIGHT cpu={cpu} tid={tid} method={method} published={published} stale={}",
                d.stale
            ));
        }
        let c = d.clock;
        let mode = if INIT.get().unwrap().local_clock {
            "local"
        } else {
            "gate"
        };
        log(format_args!(
            "GLENDA:NATIVE_CLOCK cpu={cpu} mode={mode} attempts={} local={} errors={} ticks={} gate={} wait={} hold={}",
            c.gate + c.local,
            c.local,
            c.errors,
            c.ticks,
            c.gate,
            c.wait,
            c.hold
        ));
        for (name, m) in ["submit", "ack", "other"].into_iter().zip(d.methods) {
            log(format_args!(
                "GLENDA:NATIVE_METHOD cpu={cpu} kind={name} entries={} wait={} hold={} max_wait={} max_hold={}",
                m.entries, m.wait, m.hold, m.max_wait, m.max_hold
            ));
        }
        let p = d.worst;
        log(format_args!(
            "GLENDA:NATIVE_DRAIN cpu={cpu} count={} ticks={} targets={}",
            d.total_drains, d.total_quiesce, d.total_targets
        ));
        log(format_args!(
            "GLENDA:NATIVE_PEAK cpu={cpu} kind={} method={} handle={} op={} before={} dispatch={} drains={} quiesce={} targets={} requests={}",
            p.kind,
            p.method,
            p.code[0],
            p.code[1],
            p.before,
            p.dispatch,
            p.drains,
            p.quiesce,
            p.targets,
            p.operations
        ));
        log(format_args!(
            "GLENDA:NATIVE_GATE cpu={cpu} entries={} wait={} hold={} max_wait={} max_hold={} batches={} requests={} peak={}",
            d.entries, d.wait, d.hold, d.max_wait, d.max_hold, d.batches, d.requests, d.peak
        ));
        if let Some(mode) = INIT.get().unwrap().service {
            let a = s.admission;
            log(format_args!(
                "GLENDA:NATIVE_SERVICE cpu={cpu} policy={} entries={} contended={} parked={} waits={}",
                mode.name(),
                d.entries,
                a.contended,
                a.parked,
                a.waits
            ));
        }
        idle_waiters = idle_waiters.max(s.idle_waiters);
        alarms += s.alarms;
        probes += s.probes;
        clears += s.clears;
        claimed += s.claimed;
        changed += s.changed;
        notifications += s.notifications;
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
    log(format_args!(
        "GLENDA:NATIVE_IDLE alarms={alarms} notifications={notifications}"
    ));
    let mode = if hinted() { "hint" } else { "round" };
    log(format_args!(
        "GLENDA:NATIVE_WAKE policy={mode} probes={probes} clears={clears} claimed={claimed} changed={changed}"
    ));
    log(format_args!(
        "GLENDA:NATIVE_ALARM earlier={} moves={moves}",
        EARLIER.load(Relaxed)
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
#[derive(Clone, Copy)]
struct MethodStats {
    entries: u64,
    wait: u64,
    hold: u64,
    max_wait: u64,
    max_hold: u64,
}
impl MethodStats {
    const EMPTY: Self = Self {
        entries: 0,
        wait: 0,
        hold: 0,
        max_wait: 0,
        max_hold: 0,
    };
}
#[derive(Clone, Copy)]
struct ServiceStats {
    // One terminal syscall per lane at most. Keep it separate from
    // dispatched method counts. A previously committed sender is not retried.
    inflight: (u64, u64, u64),
    stale: u64,
    clock: clock::Costs,
    methods: [MethodStats; 3],
    total_drains: u64,
    total_quiesce: u64,
    total_targets: u64,
    worst: Peak,
    entries: u64,
    wait: u64,
    hold: u64,
    max_wait: u64,
    max_hold: u64,
    batches: u64,
    requests: u64,
    peak: u64,
}
impl ServiceStats {
    const EMPTY: Self = Self {
        inflight: (0, 0, 0),
        stale: 0,
        clock: clock::Costs::ZERO,
        methods: [MethodStats::EMPTY; 3],
        total_drains: 0,
        total_quiesce: 0,
        total_targets: 0,
        worst: Peak::ZERO,
        entries: 0,
        wait: 0,
        hold: 0,
        max_wait: 0,
        max_hold: 0,
        batches: 0,
        requests: 0,
        peak: 0,
    };
}
#[derive(Clone, Copy)]
struct Peak {
    kind: u64,
    method: u64,
    code: [u64; 2],
    before: u64,
    dispatch: u64,
    drains: u64,
    quiesce: u64,
    targets: u64,
    operations: u64,
}
impl Peak {
    const ZERO: Self = Self {
        kind: 0,
        method: 0,
        code: [0; 2],
        before: 0,
        dispatch: 0,
        drains: 0,
        quiesce: 0,
        targets: 0,
        operations: 0,
    };
}
struct Visit<'a> {
    sample: Peak,
    wait: u64,
    epoch: u64,
    start: u64,
    ops: u64,
    totals: &'a mut ServiceStats,
    _guard: Access,
}
#[inline]
fn relax(cpu: usize) {
    TERMINAL.relax(&SLEEP[cpu].armed, &STOP, || {
        smp::wait_notification(cpu).unwrap_or_else(|e| fail(e))
    })
}
// INIT selects one admission protocol for the complete lifetime of the
// service graph. Final joins also use it so no CPU leaves with a pending
// notification from a service owner.
enum Access {
    Spin {
        _lock: spin::MutexGuard<'static, ()>,
    },
    Queue {
        _turn: gate::Turn<'static, MAX_CPUS>,
    },
}

fn acquire(cpu: usize, counts: &mut gate::Counts) -> Access {
    let settings = INIT.get().unwrap();
    let contend = || settings.resume.then(|| WAITERS.join());
    match settings.service.unwrap_or(gate::Policy::Spin) {
        gate::Policy::Spin => {
            let guard = if let Some(guard) = SERVICE.try_lock() {
                guard
            } else {
                counts.contended += 1;
                let _waiting = contend();
                loop {
                    while SERVICE.is_locked() {
                        relax(cpu);
                    }
                    if let Some(guard) = SERVICE.try_lock() {
                        break guard;
                    }
                }
            };
            Access::Spin { _lock: guard }
        }
        policy => Access::Queue {
            _turn: TURNS.enter(
                cpu,
                policy == gate::Policy::Park,
                counts,
                contend,
                || smp::wait_notification(cpu).unwrap_or_else(|e| fail(e)),
                |to| smp::kick(to).unwrap_or_else(|e| fail(e)),
            ),
        },
    }
}

fn enter(cpu: usize, stats: &mut Stats, kind: u64) -> Visit<'_> {
    let before = machine::ticks();
    let guard = acquire(cpu, &mut stats.admission);
    let mut start = machine::ticks();
    let wait = start.saturating_sub(before);
    if stats.overlap != 0 && LIVE_HZ.load(Relaxed) != 0 {
        let hz = LIVE_HZ.swap(0, Relaxed);
        let [a, b] = stats.pair;
        log(format_args!(
            "GLENDA:NODE_SMP hz={hz} overlap={} a={},{},{},{} b={},{},{},{}",
            stats.overlap, a.cpu, a.tid, a.start, a.end, b.cpu, b.tid, b.start, b.end
        ));
        start = machine::ticks();
    }
    let totals = &mut stats.service;
    totals.entries += 1;
    totals.wait += wait;
    totals.max_wait = totals.max_wait.max(wait);
    Visit {
        sample: Peak { kind, ..Peak::ZERO },
        wait,
        epoch: native::drain_epoch(),
        start,
        ops: OPERATIONS.load(Relaxed),
        totals,
        _guard: guard,
    }
}
impl Drop for Visit<'_> {
    fn drop(&mut self) {
        let requests = OPERATIONS.load(Relaxed).wrapping_sub(self.ops);
        let hold = machine::ticks().saturating_sub(self.start);
        let s = &mut self.totals;
        s.hold += hold;
        // Reuse the gate timestamps. Idle, fault and pre-dispatch returns
        // are part of "other" so each CPU reconciles with its own totals.
        let method = match self.sample.method {
            0x510 => 0,
            0x511 => 1,
            _ => 2,
        };
        // Also retain the clock subset of "other" for matched gate/local trials.
        if self.sample.method == 0x407 {
            s.clock.gated(self.wait, hold);
        }
        let m = &mut s.methods[method];
        m.entries += 1;
        m.wait += self.wait;
        m.hold += hold;
        m.max_wait = m.max_wait.max(self.wait);
        m.max_hold = m.max_hold.max(hold);
        let [drains, quiesce, targets] = native::drain_sample(self.epoch);
        s.total_drains += drains;
        s.total_quiesce += quiesce;
        s.total_targets += targets;
        if hold > s.max_hold {
            s.max_hold = hold;
            s.worst = Peak {
                drains,
                quiesce,
                targets,
                operations: requests,
                ..self.sample
            };
        }
        s.requests += requests;
        s.peak = s.peak.max(requests);
        if requests > 1 {
            s.batches += 1;
        }
    }
}
fn service(
    app: &Process,
    cpu: usize,
    slot: u64,
    job: Job,
    r: Receipt,
    aliases: &mut u64,
    stats: &mut Stats,
    submitted: Option<Submitted>,
) {
    let mut visit = enter(cpu, stats, 1);
    if STOP.load(Acquire) {
        // The root reaper won SERVICE after this lane dropped its lease.
        // Use only the stopped register frame. The endpoint is already gone.
        if app.go_smp && matches!(r.trap, Trap::Syscall) {
            let req = decode(&job.frame);
            let method = if req.number == INVOKE { req.method } else { 0 };
            visit.totals.inflight = (job.tid, method, u64::from(submitted.is_some()));
        }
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
            if app.go_smp && matches!(r.trap, Trap::Syscall) {
                visit.totals.stale += 1;
            }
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
            let req = decode(&frame);
            if req.number == INVOKE && matches!(req.method, 0x510 | 0x511 | 0x526 | 0x407) {
                visit.sample.method = req.method;
            }
            let start = machine::ticks();
            visit.sample.before = start.saturating_sub(visit.start);
            dispatch_inner(app, &mut frame, Some(&mut visit.sample.code), submitted);
            visit.sample.dispatch = machine::ticks().saturating_sub(start);
            if visit.sample.method == 0x407 && frame.regs[machine::OUTPUTS[0]] != 0 {
                visit.totals.clock.errors += 1;
            }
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
        TERMINAL.draining(pid());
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
    service_wakes(app);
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
    let settings = INIT.call_once(|| {
        let hint = policy();
        let local_queue = queue::policy();
        let resume = resume::enabled(
            crate::platform::options().text,
            app.go_smp && !app.go_cluster_smp,
            hint,
        )
        .unwrap_or_else(|e| fail(e));
        let detail = overlap::enabled(crate::platform::options().text).unwrap_or_else(|e| fail(e));
        let local_clock = clock::local(crate::platform::options().text, app.go_runtime, app.go_smp)
            .unwrap_or_else(|e| fail(e));
        if app.go_cluster_smp {
            LIVE_HZ.store(hz, Relaxed);
        }
        publish(1);
        Settings {
            hint,
            queue: local_queue,
            detail,
            local_clock,
            resume,
            service: gate::Policy::read(crate::platform::options().text)
                .unwrap_or_else(|e| fail(e)),
        }
    });
    let try_local = settings.local_clock || settings.queue != queue::Policy::Gate;
    let (hint, detail) = (settings.hint, settings.detail);
    'worker: while !STOP.load(Acquire) {
        // Only one worker enters for a due alarm. Recompute after
        // taking SERVICE: cancellation or a new reply may have won.
        let deadline = POLL.load(Acquire);
        if deadline != u64::MAX
            && deadline <= machine::ticks()
            && POLLING
                .compare_exchange(false, true, AcqRel, Relaxed)
                .is_ok()
        {
            let _guard = enter(cpu, &mut stats, 2);
            if STOP.load(Acquire) {
                break;
            }
            let due = {
                let mut q = QUEUE.lock();
                let mask = q.due(machine::ticks(), hz.div_ceil(1000));
                POLL.store(q.next(), SeqCst);
                mask
            };
            if due != 0 {
                memory::refresh(&mut aliases);
                poll(app, due | SIGNALLED.swap(0, Relaxed));
                service_wakes(app);
                memory::detach();
                native::reopen();
                notify(app, cpu, false);
            }
            POLLING.store(false, Release);
        }
        if READY.load(Acquire) == 0 {
            SLEEP[cpu].armed.store(true, SeqCst);
            let alarm = needs_alarm()
                && ALARM
                    .compare_exchange(MAX_CPUS, cpu, SeqCst, Relaxed)
                    .is_ok();
            // READY/STOP publication precedes the producer's armed check.
            // An IPI arriving after this check stays pending until wait_irq.
            if READY.load(SeqCst) == 0 && !STOP.load(SeqCst) {
                SLEEP[cpu].epoch.fetch_add(1, SeqCst);
                stats.idle_waiters = idle_waiters(app, stats.idle_waiters);
                if alarm {
                    // Pair publication with a fresh deadline read. Changes
                    // after it kick this CPU, even if IRQs are still masked.
                    let at = POLL.load(SeqCst);
                    PROGRAMMED.store(at, SeqCst);
                    if at != u64::MAX && POLL.load(SeqCst) == at && machine::ticks() < at {
                        let previous = PREVIOUS.swap(cpu, Relaxed);
                        if previous != MAX_CPUS && previous != cpu {
                            stats.migrations += 1;
                        }
                        stats.alarms += 1;
                        smp::idle(cpu, at).unwrap_or_else(|e| fail(e));
                    }
                    PROGRAMMED.store(u64::MAX, SeqCst);
                } else {
                    stats.notifications += 1;
                    smp::wait_notification(cpu).unwrap_or_else(|e| fail(e));
                }
                SLEEP[cpu].epoch.fetch_add(1, SeqCst);
            }
            SLEEP[cpu].armed.store(false, SeqCst);
            if alarm {
                ALARM.store(MAX_CPUS, SeqCst);
                // If we take work now, transfer the timed wait to a peer.
                // Otherwise this worker can immediately claim it again.
                if READY.load(SeqCst) != 0 && needs_alarm() && !STOP.load(Acquire) {
                    let _guard = enter(cpu, &mut stats, 3);
                    if !STOP.load(Acquire) {
                        notify(app, cpu, false);
                    }
                }
            }
            continue;
        }
        let Some(lease) = native::borrow(cpu) else {
            relax(cpu);
            continue;
        };
        let Some((slot, mut job)) = take(&mut cursor, hint, &mut stats) else {
            continue;
        };
        let deadline = machine::ticks() + hz / 100;
        let mut resumed = false;
        let (r, direct, submitted, sample) = loop {
            let grant = grants.issue(slot as usize, job.tid, job.root, cpu, deadline);
            let r = local
                .run(&lease, &grant, &mut job.frame)
                .unwrap_or_else(|e| fail(e));
            grants.collect(grant, &r);
            if try_local && matches!(r.trap, Trap::Syscall) {
                match queue::run(app, &lease, slot, &mut job, aliases, &mut stats, settings) {
                    queue::Outcome::Gate => (),
                    queue::Outcome::Service(done, span) => break (r, false, Some(done), span),
                    queue::Outcome::Returned { resumable } => {
                        if settings.resume && resumable {
                            // No job or endpoint guard survives queue::run. Only
                            // this CPU's lane and non-blocking peer samples are
                            // touched before the final scheduling checks.
                            stats.record(app, cpu, job.tid, &r, detail);
                            let now = machine::ticks();
                            if stats.resumes.allow(
                                resumed,
                                READY.load(SeqCst) != 0,
                                &WAITERS,
                                now >= deadline
                                    || now >= POLL.load(SeqCst)
                                    || POLLING.load(Acquire),
                                r.kicked || STOP.load(Acquire) || lease.closing(),
                            ) {
                                // Round selection with no other ready slot
                                // would leave the cursor in exactly this state.
                                resumed = true;
                                continue;
                            }
                            put(slot, job);
                            continue 'worker;
                        }
                        break (r, true, None, None);
                    }
                }
            }
            let timer = matches!(r.trap, Trap::Timer);
            break (r, timer, None, None);
        };
        if direct {
            put(slot, job)
        }
        drop(lease);
        if let Some((start, end)) = sample {
            stats.queues.record(
                app,
                Run {
                    cpu,
                    tid: job.tid,
                    start,
                    end,
                },
            );
        }
        stats.record(app, cpu, job.tid, &r, detail);
        if !direct {
            service(app, cpu, slot, job, r, &mut aliases, &mut stats, submitted)
        }
    }
    // Join any outstanding sender before allowing this CPU to leave.
    let _guard = acquire(cpu, &mut gate::Counts::default());
    *LANES[cpu].totals.lock() = stats;
    if LEFT.fetch_add(1, AcqRel) + 1 == count {
        report(app, detail);
        finish(STATUS.load(Acquire))
    }
}
