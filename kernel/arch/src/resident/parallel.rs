//! The firmware entry role ends at the enrollment barrier. Each admitted
//! CPU runs the same loop with its own inbox, execution cursor, timer and
//! register frame. Any CPU can enter the signed service graph.
//! A CPU can publish a completion and keep executing while another CPU
//! services it. The non-reentrant ENV instance has one current owner,
//! acquired without blocking. Local traps and user execution do not
//! acquire the instance or rendezvous with peers.
use super::*;
use crate::smp::{
    self,
    permit::{Cursor, Owners, Permit},
    user,
};
use core::sync::atomic::{
    AtomicBool, AtomicUsize,
    Ordering::{AcqRel, Acquire, Release, SeqCst},
};
use glenda_core::boot::MAX_CPUS;
use heapless::spsc::{Consumer, Producer, Queue};

#[cfg(debug_assertions)]
mod audit;
mod capacity;
mod cycle;
mod dispatch;
mod execution;
mod idle;
mod interest;
pub(crate) mod io;
mod mailbox;
mod seal;
mod stats;
use seal::{ALL_ROOTS, blocked};
use dispatch::{Policy, Return};
use mailbox::{Channels, Completion, Duplex};
use stats::Stats;
pub(super) use stats::{cpu_info, cpu_mask, cpu_totals};
type Check<T = ()> = Result<T, &'static str>;

const DEPTH: usize = 2;

struct Domain {
    depth: usize,
    batch: usize,
    selections: usize,
    local: bool,
    values: bool,
    negative: bool,
    wall: bool,
    work_first: bool,
    wake: u64,
    poll_ticks: u64,
    merge: bool,
    tickless: bool,
    ids: [usize; MAX_CPUS],
    online: [u64; MAX_CPUS / 64],
    count: usize,
    root: u64,
    low: u64,
    hz: u64,
}

impl Domain {
    fn cpus(&self) -> &[usize] {
        &self.ids[..self.count]
    }
}

static DOMAIN: Once<Domain> = Once::new();
static POLICY: Mutex<Policy> = Mutex::new(Policy::new());
static ONLINE: AtomicUsize = AtomicUsize::new(0);
static PARK: Once<smp::ipi::Park> = Once::new();
static RETIRED: AtomicUsize = AtomicUsize::new(0);
static CLOSING: AtomicBool = AtomicBool::new(false);
static NOTIFIED: AtomicBool = AtomicBool::new(false);
// A service owner extends this mask monotonically until release.
static SEALED: AtomicU64 = AtomicU64::new(0);
static LIVE: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static RESELECT: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static INTEREST: interest::Directory = interest::Directory::new();

pub(super) fn watch(slot: u64, address: u64) -> Result<(), i64> {
    if !DOMAIN.get().is_some_and(|d| d.negative && d.local) || !POLICY.is_locked() {
        return Err(-22);
    }
    INTEREST.insert(slot as usize, address)
}

static LOCAL_EPOCH: AtomicU64 = AtomicU64::new(1);
static CANCELLED: AtomicU64 = AtomicU64::new(0);
// Take each fixed queue exactly once at enrollment and split it into
// independent handles. The mutex around the allocation is never touched
// again on the running system. SPSC reserves one unused entry.
static RINGS: [Mutex<Duplex>; MAX_CPUS] = [const { Mutex::new(Duplex::new()) }; MAX_CPUS];
static LANES: [Lane; MAX_CPUS] = [const { Lane::new() }; MAX_CPUS];

// SBI base identity is local to the executing hart. A service might be
// running on a different CPU when the caller asks about that hart.
#[cfg(target_arch = "riscv64")]
static HART_ID: [Once<[u64; 3]>; MAX_CPUS] = [const { Once::new() }; MAX_CPUS];

#[cfg(target_arch = "riscv64")]
fn read_hart_id() -> [u64; 3] {
    [
        sbi_rt::get_mvendorid() as u64,
        sbi_rt::get_marchid() as u64,
        sbi_rt::get_mimpid() as u64,
    ]
}

#[cfg(target_arch = "riscv64")]
pub(super) fn hart_id(cpu: u64, key: u64) -> Reply {
    if key >= 3 {
        return Err(-22);
    }
    if !published() && cpu == 0 {
        return Ok(read_hart_id()[key as usize]);
    }
    HART_ID
        .get(cpu as usize)
        .and_then(Once::get)
        .map(|id| id[key as usize])
        .ok_or(-22)
}

#[derive(Clone, Copy)]
struct Local {
    version: u64,
    values: [u64; 4],
    empty_op: u64,
    number: usize,
    result: usize,
    tid_op: u64,
    pid_op: u64,
    pid: u64,
    parent: u64,
    parent_op: u64,
    time_op: u64,
    cpu_op: u64,
    first: usize,
    second: usize,
    clocks: u64,
    wall_clocks: u64,
}

struct Run {
    budget: u64,
    grant: Permit,
    frame: Frame,
    local: Option<Local>,
}

enum Work {
    Execute(Run),
    Poll(u64),
}

// Separate cache lines for each CPU. The signal word never stands in for
// the work itself. A masked, coalesced or delayed interrupt is harmless.
#[repr(C, align(128))]
struct Lane {
    ready: AtomicUsize,
    pending: AtomicUsize,
    occupied: AtomicUsize,
    sleeping: AtomicBool,
    signalled: AtomicBool,
    mapping_epoch: AtomicU64,
    reading: AtomicU64,
    executing: AtomicU64,
    receiver: Mutex<Option<Channels>>,
    stats: Stats,
}

impl Lane {
    const fn new() -> Self {
        Self {
            ready: AtomicUsize::new(0),
            pending: AtomicUsize::new(0),
            occupied: AtomicUsize::new(0),
            sleeping: AtomicBool::new(false),
            signalled: AtomicBool::new(false),
            mapping_epoch: AtomicU64::new(0),
            reading: AtomicU64::new(0),
            executing: AtomicU64::new(0),
            receiver: Mutex::new(None),
            stats: Stats::new(),
        }
    }

    // Normal requests and service handoff share one notification for the
    // current sleep. Invalidation, shutdown and control never use this gate.
    // A sender may still be in flight when the receiver rechecks its inbox.
    // A late IPI is harmless: only the queues grant work.
    fn notify(&self, to: usize, d: &Domain) -> Check {
        if d.merge && self.signalled.swap(true, SeqCst) {
            self.stats.delivery.merged.fetch_add(1, Relaxed);
            return Ok(());
        }
        cycle::kick(to)?;
        self.stats.delivery.sent.fetch_add(1, Relaxed);
        Ok(())
    }

    fn submit(
        &self,
        tx: &mut Producer<'static, Work>,
        from: usize,
        to: usize,
        depth: usize,
        work: Work,
    ) -> Check {
        // The service holder has reserved a completion slot. There is
        // only one logical producer, even as policy moves between CPUs.
        if !cycle::enabled(to) { return Err("closed CPU lane"); }
        debug_assert_eq!(self.occupied.load(Relaxed) + 1, depth);
        if depth > domain().depth || tx.enqueue(work).is_err() {
            return Err("processor inbox occupied");
        }
        // The policy lease is the only writer on both admission and
        // collection. Publish a mirror for autonomous retirement checks.
        self.occupied.store(depth, Release);
        self.stats.delivery.admitted.fetch_add(1, Relaxed);
        self.stats.delivery.high.fetch_max(depth as u64, Relaxed);
        self.ready.fetch_add(1, SeqCst);
        if from != to && self.sleeping.load(SeqCst) {
            self.notify(to, domain())?;
        }
        Ok(())
    }
}

pub(crate) fn published() -> bool {
    DOMAIN.get().is_some()
}

fn domain() -> &'static Domain {
    DOMAIN.get().expect("unpublished scheduler")
}

// Only a service owner may close the reader gate. Readers leave their
// architecture-specific user root and release their flag *before* waiting
// for the policy lock. Thus a mapping editor never waits on its own lock.
pub(crate) fn quiesce() {
    quiesce_root(ALL_ROOTS)
}

// ENV has exclusive access to the owners table. Redirect just the current
// incarnation, including a permit still in an inbox. Never wait for a
// receipt here, since collecting one requires returning from ENV first.
pub(super) fn reselect(slot: u64) -> Reply {
    if !(1..SLOTS as u64).contains(&slot) {
        return Err(-22);
    }
    let slot = slot as usize;
    let decision = LIVE[slot].load(Acquire);
    if decision == 0 {
        return Ok(0);
    }
    let cpu = (decision & 255) as usize;
    let lane = &LANES[cpu];
    RESELECT[slot].store(decision, SeqCst);
    if lane.executing.load(SeqCst) == decision {
        cycle::kick(cpu).unwrap_or_else(|e| fail(e));
        let start = machine::ticks();
        while lane.executing.load(SeqCst) == decision {
            if machine::ticks().wrapping_sub(start) > domain().hz.saturating_mul(5) {
                fail("redirected execution did not retire")
            }
            core::hint::spin_loop();
        }
    }
    Ok(0)
}

pub(crate) fn quiesce_root(root: u64) {
    if !published() {
        return;
    }
    let old = SEALED.load(SeqCst);
    let target = seal::extend(old, root);
    if target == old {
        return;
    }
    SEALED.store(target, SeqCst);
    LOCAL_EPOCH.fetch_add(1, AcqRel);
    let d = domain();
    let start = machine::ticks();
    for &cpu in d.cpus() {
        if blocked(LANES[cpu].reading.load(SeqCst), target) {
            cycle::kick(cpu).unwrap_or_else(|e| fail(e));
        }
    }
    for &cpu in d.cpus() {
        while blocked(LANES[cpu].reading.load(SeqCst), target) {
            if machine::ticks().wrapping_sub(start) > d.hz.saturating_mul(5) {
                fail("user root still active")
            }
            core::hint::spin_loop();
        }
    }
}

// Cancellation is called from the trusted context teardown method, already
// holding POLICY. Do not reacquire that lock. A delayed receipt carries its
// old decision ID and cannot update a reused slot.
pub(super) fn cancel(slot: usize) {
    if published() && LIVE[slot].swap(0, SeqCst) != 0 {
        CANCELLED.fetch_or(1 << (slot - 1), Release);
    }
}

fn finish(cpu: usize, d: &Domain) -> Check {
    quiesce();
    CLOSING.store(true, SeqCst);
    cycle::shutdown()?;
    for &other in d.cpus() {
        if cpu != other {
            cycle::kick(other)?;
        }
    }
    NOTIFIED.store(true, Release);
    if let Some(park) = PARK.get() {
        park.close()?;
    }
    Ok(())
}

fn run(cpu: usize, host: &Host, d: &Domain) -> Check {
    let lane = &LANES[cpu];
    #[cfg(target_arch = "riscv64")]
    HART_ID[cpu].call_once(read_hart_id);
    let mut cursor = Cursor::default();
    let mut channels = lane
        .receiver
        .lock()
        .take()
        .ok_or("CPU receiver unavailable")?;
    let mut previous = 0;
    if ONLINE.fetch_add(1, AcqRel) + 1 == d.count {
        // The last arriving worker performs the first policy invocation.
        // There is no processor identity check or dedicated service CPU.
        mailbox::start(host, cpu, d)?;
    } else {
        while ONLINE.load(Acquire) < d.count {
            core::hint::spin_loop();
        }
    }
    while let Some(work) = channels.next(host, cpu, lane, d, &mut previous)? {
        let result = match work {
            Work::Execute(job) => {
                execution::execute(&mut cursor, &mut previous, cpu, d, lane, job)?
            }
            Work::Poll(until) => {
                #[cfg(debug_assertions)]
                let _park = audit::park(cpu)?;
                previous = 0;
                let begin = machine::ticks();
                lane.stats.asleep.enter(begin);
                while !CLOSING.load(Acquire) && machine::ticks() < until {
                    smp::idle(cpu, until)?;
                }
                let end = machine::ticks();
                lane.stats.asleep.exit(end);
                lane.stats.idle.fetch_add(end.wrapping_sub(begin), Relaxed);
                lane.stats.waits.fetch_add(1, Relaxed);
                Return::Wake
            }
        };
        channels.complete(lane, result)?;
    }
    channels.retire(cpu, lane, &mut cursor, d)
}

pub(crate) fn worker(cpu: usize) {
    let d = domain();
    let host = HOST.get().expect("scheduler before services");
    // From this point on the temporary firmware view is no longer needed.
    machine::activate(d.root, d.low);
    machine::stop_timer().unwrap_or_else(|e| fail(e));
    #[cfg(target_arch = "x86_64")]
    machine::retire_boot_irq().unwrap_or_else(|e| fail(e));
    if d.cpus().contains(&cpu) {
        smp::online(cpu).unwrap_or_else(|e| fail(e));
        run(cpu, host, d).unwrap_or_else(|e| fail(e));
        while !NOTIFIED.load(Acquire) {
            core::hint::spin_loop();
        }
        machine::stop_timer().unwrap_or_else(|e| fail(e));
        smp::offline(cpu).unwrap_or_else(|e| fail(e));
    } else {
        PARK.get()
            .expect("missing static CPU control")
            .wait(cpu)
            .unwrap_or_else(|e| fail(e));
    }
    RETIRED.fetch_add(1, AcqRel);
}

pub(super) fn session(host: &Host) -> Check {
    let topology = user::topology();
    let (root, low) = host.vm.lock().service_roots();
    let mut domain = Domain {
        depth: DEPTH,
        batch: 4,
        selections: 1,
        local: true,
        values: true,
        negative: false,
        // UTC and monotonic clock permissions are independent. The
        // persona must authorize both afresh on every dispatch.
        wall: true,
        work_first: false,
        wake: 3,
        merge: true,
        tickless: true,
        poll_ticks: 0,
        ids: [0; MAX_CPUS],
        online: [0; MAX_CPUS / 64],
        count: 0,
        root,
        low,
        hz: host.scale.hz(),
    };
    let mut omit = None;
    let mut poll_us = 0;
    let mut selections = None;
    for arg in options().text.split_ascii_whitespace() {
        if let Some(value) = arg.strip_prefix("glenda.smp.refill=") {
            let n = value
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=8).contains(n))
                .ok_or("invalid scheduling refill limit")?;
            if selections.replace(n).is_some() {
                return Err("duplicate scheduling refill limit");
            }
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.poll_us=") {
            poll_us = value
                .parse::<u64>()
                .ok()
                .filter(|&n| n <= 200)
                .ok_or("invalid completion poll interval")?;
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.idle=") {
            domain.tickless = match value {
                "event" => true,
                "tick" => false,
                _ => return Err("invalid idle mode"),
            };
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.notify=") {
            domain.merge = match value {
                "merge" => true,
                "each" => false,
                _ => return Err("invalid notification mode"),
            };
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.wake=") {
            domain.wake = match value {
                "off" => 0,
                "resume" => 1,
                "on" => 3,
                "fair" => 7,
                "timed" => 11,
                _ => return Err("invalid waiter dispatch mode"),
            };
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.order=") {
            domain.work_first = match value {
                "service" => false,
                "work" => true,
                _ => return Err("invalid grant dispatch order"),
            };
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.wall=") {
            domain.wall = match value {
                "off" => false,
                "on" => true,
                _ => return Err("invalid local wall clock mode"),
            };
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.negative=") {
            domain.negative = match value {
                "on" => true,
                "off" => false,
                _ => return Err("invalid empty queue mode"),
            };
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.values=") {
            domain.values = match value {
                "on" => true,
                "off" => false,
                _ => return Err("invalid local value mode"),
            };
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.batch=") {
            domain.batch = value
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=16).contains(n))
                .ok_or("invalid CPU service batch")?;
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.depth=") {
            domain.depth = match value {
                "1" => 1,
                "2" => 2,
                _ => return Err("invalid CPU queue depth"),
            };
        }
        if let Some(value) = arg.strip_prefix("glenda.smp.local=") {
            domain.local = match value {
                "on" => true,
                "off" => false,
                _ => return Err("invalid local service mode"),
            };
        }
        if let Some(s) = arg.strip_prefix("glenda.cpu.offline=") {
            let id = s.parse::<usize>().map_err(|_| "invalid offline CPU")?;
            if omit.replace(id).is_some() || !topology.ids[..topology.count].contains(&id) {
                return Err("unknown or repeated offline CPU");
            }
        }
    }
    for &id in &topology.ids[..topology.count] {
        if Some(id) != omit {
            domain.ids[domain.count] = id;
            domain.online[id / 64] |= 1 << (id % 64);
            domain.count += 1;
        }
    }
    if block_irq::enabled() && !domain.cpus().iter().copied().any(block_irq::receives) {
        return Err("no online block IRQ destination");
    }
    if domain.count == 0 {
        return Err("cannot offline last CPU");
    }
    // A task that needs full policy handling (e.g. a registered wait or
    // changed affinity) cannot be dispatched as a bare peer frame. Let a
    // burst fill idle CPUs, without monopolizing the service graph. A
    // solitary runnable thread never requests another selection.
    domain.selections = selections.unwrap_or_else(|| domain.count.min(4));
    if selections.is_none() {
        detail(format_args!(
            "GLENDA:CPU_AUTO_REFILL limit={}",
            domain.selections
        ));
    }
    cycle::configure(&domain)?;
    if let Some(cpu) = omit {
        PARK.call_once(|| smp::ipi::Park::new(cpu));
    }
    domain.values &= domain.local;
    domain.poll_ticks = host.scale.ticks_ceil(poll_us * 1000);
    status(
        "Scheduler",
        format_args!(
            "{} online CPUs, per-CPU timers and run queues",
            domain.count
        ),
    );
    detail(format_args!(
        "GLENDA:DISPATCH_SET cpus={} first={} offline={}",
        domain.count,
        topology.first,
        omit.unwrap_or(MAX_CPUS)
    ));
    detail(format_args!(
        "GLENDA:CPU_MODE local={} depth={}",
        u8::from(domain.local),
        domain.depth
    ));
    detail(format_args!(
        "GLENDA:CPU_SERVICE batch={} values={} poll_us={poll_us}",
        domain.batch,
        u8::from(domain.values)
    ));
    {
        let mut policy = POLICY.lock();
        policy.capacity = capacity::Capacity::new(domain.online, domain.count, domain.depth);
        for &id in domain.cpus() {
            let storage = RINGS[id].try_lock().ok_or("CPU ring already bound")?;
            let channels = spin::mutex::MutexGuard::leak(storage).split(&mut policy, id);
            *LANES[id].receiver.lock() = Some(channels);
        }
    }
    let d = DOMAIN.call_once(|| domain);
    user::publish();
    worker(topology.first);
    let start = machine::ticks();
    while RETIRED.load(Acquire) != topology.count {
        if machine::ticks().wrapping_sub(start) > d.hz.saturating_mul(5) {
            fail("processor retirement timeout")
        }
        core::hint::spin_loop();
    }
    if let Some(cpu) = omit {
        let [sent, consumed, waits, cancelled] = PARK.get().unwrap().counts();
        if sent != consumed || consumed != waits || waits + cancelled != 1 {
            return Err("unbalanced static CPU notification");
        }
        detail(format_args!(
            "GLENDA:CPU_PARK cpu={cpu} sent={sent} consumed={consumed} waits={waits} cancelled={cancelled}"
        ));
    }
    cycle::report();
    stats::report(host, d);
    Ok(())
}

/// The temporary service hierarchy normally omits secondary stacks.
/// Map only each admitted AP stack, never its adjacent startup-local area.
pub(super) fn map_stacks(boot: &BootInfo<'_>, tables: &mut Tables) -> Result<(), &'static str> {
    for cpu in boot.cpus().filter(|c| c.flags == 2) {
        let base = cpu
            .stack_top
            .checked_sub(cpu.stack_bytes)
            .ok_or("AP stack range")?;
        let region = boot
            .memory()
            .find(|r| {
                r.kind == glenda_core::boot::BOOTSTRAP
                    && r.va <= base
                    && cpu.stack_top - r.va <= r.bytes
                    && r.flags == 3
                    && r.attr == 0
            })
            .ok_or("AP stack memory")?;
        if region.va < boot.first_sp() && boot.first_sp() - region.va <= region.bytes {
            continue;
        }
        tables.map(
            tables.root,
            base,
            region.pa + (base - region.va),
            cpu.stack_bytes,
            3,
            0,
        )?;
    }
    Ok(())
}
