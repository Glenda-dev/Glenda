//! The firmware entry role ends at the enrollment barrier. Each admitted
//! CPU runs the same loop with its own inbox, execution cursor, timer and
//! register frame. A returning CPU enters the signed service graph itself.
//! Policy calls serialize access to the single trusted ENV page. No such
//! lock is held across user execution or idle. Mappings use a separate
//! drain barrier, so ordinary local traps do not rendezvous with peers.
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
use heapless::{
    Deque,
    spsc::{Consumer, Producer, Queue},
};
use spin::mutex::TicketMutex;

mod dispatch;
mod execution;
mod stats;
use dispatch::{Policy, Return};
use stats::Stats;
pub(super) use stats::{cpu_count, cpu_info};
type Check<T = ()> = Result<T, &'static str>;

const DEPTH: usize = 2;

struct Domain {
    depth: usize,
    local: bool,
    ids: [usize; MAX_CPUS],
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
static POLICY: TicketMutex<Policy> = TicketMutex::new(Policy::new());
static ONLINE: AtomicUsize = AtomicUsize::new(0);
static ARRIVED: AtomicUsize = AtomicUsize::new(0);
static RETIRED: AtomicUsize = AtomicUsize::new(0);
static CLOSING: AtomicBool = AtomicBool::new(false);
static NOTIFIED: AtomicBool = AtomicBool::new(false);
// Zero permits all live roots, a nonzero value closes that root. A
// transaction touching another root upgrades before its first edit.
const ALL_ROOTS: u64 = u64::MAX;
static SEALED: AtomicU64 = AtomicU64::new(0);
static LIVE: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static RESELECT: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static LOCAL_EPOCH: AtomicU64 = AtomicU64::new(1);
static CANCELLED: AtomicU64 = AtomicU64::new(0);
// Take each fixed queue exactly once at enrollment and split it into
// independent handles. The mutex around the allocation is never touched
// again on the running system. SPSC reserves one unused entry.
static RINGS: [Mutex<Queue<Work, { DEPTH + 1 }>>; MAX_CPUS] =
    [const { Mutex::new(Queue::new()) }; MAX_CPUS];
static LANES: [Lane; MAX_CPUS] = [const { Lane::new() }; MAX_CPUS];

#[derive(Clone, Copy)]
struct Local {
    version: u64,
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
#[repr(align(128))]
struct Lane {
    ready: AtomicUsize,
    occupied: AtomicUsize,
    sleeping: AtomicBool,
    mapping_epoch: AtomicU64,
    reading: AtomicU64,
    executing: AtomicU64,
    receiver: Mutex<Option<Consumer<'static, Work>>>,
    stats: Stats,
}

impl Lane {
    const fn new() -> Self {
        Self {
            ready: AtomicUsize::new(0),
            occupied: AtomicUsize::new(0),
            sleeping: AtomicBool::new(false),
            mapping_epoch: AtomicU64::new(0),
            reading: AtomicU64::new(0),
            executing: AtomicU64::new(0),
            receiver: Mutex::new(None),
            stats: Stats::new(),
        }
    }

    fn submit(
        &self,
        tx: &mut Producer<'static, Work>,
        from: usize,
        to: usize,
        work: Work,
    ) -> Check {
        // The service holder has reserved a completion slot. There is
        // only one logical producer, even as policy moves between CPUs.
        let depth = self.occupied.fetch_add(1, AcqRel) + 1;
        if depth > domain().depth || tx.enqueue(work).is_err() {
            return Err("processor inbox occupied");
        }
        self.stats.high.fetch_max(depth as u64, Relaxed);
        if self.ready.fetch_add(1, SeqCst) == 0 && from != to && self.sleeping.load(SeqCst) {
            smp::kick(to)?;
        }
        Ok(())
    }

    fn take(
        &self,
        rx: &mut Consumer<'static, Work>,
        cpu: usize,
        domain: &Domain,
    ) -> Check<Option<Work>> {
        loop {
            if CLOSING.load(SeqCst) {
                return Ok(None);
            }
            if self.ready.load(Acquire) != 0 {
                // The consumer is unique. A queued decision is already
                // snapshotted and can be executed while ENV is occupied.
                self.ready.fetch_sub(1, AcqRel);
                return rx.dequeue().map(Some).ok_or("empty processor inbox");
            }
            // A publication either sees sleeping, or this recheck sees
            // ready. Never go to sleep while holding the inbox lock.
            self.sleeping.store(true, SeqCst);
            if self.ready.load(SeqCst) == 0 && !CLOSING.load(SeqCst) {
                let begin = machine::ticks();
                smp::idle(cpu, begin.saturating_add(domain.hz / 10))?;
                self.stats
                    .idle
                    .fetch_add(machine::ticks().wrapping_sub(begin), Relaxed);
            }
            self.sleeping.store(false, SeqCst);
        }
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

fn blocked(root: u64, seal: u64) -> bool {
    root != 0 && (seal == root || seal == ALL_ROOTS)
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
        smp::kick(cpu).unwrap_or_else(|e| fail(e));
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
    if blocked(root, old) {
        return;
    }
    let target = if root == 0 || old != 0 {
        ALL_ROOTS
    } else {
        root
    };
    SEALED.store(target, SeqCst);
    LOCAL_EPOCH.fetch_add(1, AcqRel);
    let d = domain();
    let start = machine::ticks();
    for &cpu in d.cpus() {
        if blocked(LANES[cpu].reading.load(SeqCst), target) {
            smp::kick(cpu).unwrap_or_else(|e| fail(e));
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
    for &other in d.cpus() {
        if cpu != other {
            smp::kick(other)?;
        }
    }
    NOTIFIED.store(true, Release);
    Ok(())
}

fn run(cpu: usize, host: &Host, d: &Domain) -> Check {
    let lane = &LANES[cpu];
    let mut cursor = Cursor::default();
    let mut rx = lane
        .receiver
        .lock()
        .take()
        .ok_or("CPU receiver unavailable")?;
    let mut previous = 0;
    if ONLINE.fetch_add(1, AcqRel) + 1 == d.count {
        // The last arriving worker performs the first policy invocation.
        // There is no processor identity check or dedicated service CPU.
        let mut policy = POLICY.lock();
        if policy.service(host, cpu, d, Return::Start)? {
            return finish(cpu, d);
        }
        SEALED.store(0, SeqCst);
    } else {
        while ONLINE.load(Acquire) < d.count {
            core::hint::spin_loop();
        }
    }
    // A completion never waits for room in a remote queue. Bound the
    // number of intervening decisions before serving the oldest receipt.
    let mut replies: Deque<Return, DEPTH> = Deque::new();
    let mut deferred = false;
    while !CLOSING.load(Acquire) {
        if !replies.is_empty() {
            let wait = machine::ticks();
            let mut lease = POLICY.try_lock();
            if lease.is_none()
                && !deferred
                && replies.len() < d.depth
                && lane.ready.load(Acquire) != 0
            {
                deferred = true;
                lane.stats.deferred.fetch_add(1, Relaxed);
            } else {
                let mut policy = lease.take().unwrap_or_else(|| POLICY.lock());
                let start = machine::ticks();
                lane.stats.wait.fetch_add(start.wrapping_sub(wait), Relaxed);
                if CLOSING.load(Acquire) {
                    break;
                }
                // Kernel aliases may have been updated on another CPU.
                if policy.last != cpu {
                    machine::activate(d.root, d.low);
                    policy.last = cpu;
                }
                let result = replies.pop_front().ok_or("missing local receipt")?;
                deferred = false;
                if lane.occupied.fetch_sub(1, AcqRel) == 0 {
                    return Err("unowned local receipt");
                }
                if policy.service(host, cpu, d, result)? {
                    finish(cpu, d)?;
                    break;
                }
                lane.stats
                    .system
                    .fetch_add(machine::ticks().wrapping_sub(start), Relaxed);
                SEALED.store(0, SeqCst);
                continue;
            }
        }
        let Some(work) = lane.take(&mut rx, cpu, d)? else {
            break;
        };
        let result = match work {
            Work::Execute(job) => {
                if previous != job.grant.tid {
                    previous = job.grant.tid;
                    host.switches.fetch_add(1, Relaxed);
                }
                execution::execute(&mut cursor, cpu, d, lane, job)?
            }
            Work::Poll(until) => {
                previous = 0;
                let begin = machine::ticks();
                while !CLOSING.load(Acquire) && machine::ticks() < until {
                    smp::idle(cpu, until)?;
                }
                let elapsed = machine::ticks().wrapping_sub(begin);
                lane.stats.idle.fetch_add(elapsed, Relaxed);
                host.idle_ticks.fetch_add(elapsed, Relaxed);
                lane.stats.waits.fetch_add(1, Relaxed);
                Return::Wake
            }
        };
        if replies.push_back(result).is_err() {
            return Err("processor completion capacity");
        }
    }
    Ok(())
}

pub(crate) fn worker(cpu: usize) {
    let d = domain();
    let host = HOST.get().expect("scheduler before services");
    // From this point on the temporary firmware view is no longer needed.
    machine::activate(d.root, d.low);
    ARRIVED.fetch_add(1, AcqRel);
    if d.cpus().contains(&cpu) {
        smp::online(cpu).unwrap_or_else(|e| fail(e));
        run(cpu, host, d).unwrap_or_else(|e| fail(e));
        while !NOTIFIED.load(Acquire) {
            core::hint::spin_loop();
        }
        machine::stop_timer().unwrap_or_else(|e| fail(e));
        smp::offline(cpu).unwrap_or_else(|e| fail(e));
    } else {
        // An explicitly excluded CPU cannot receive scheduling work or
        // acknowledge a permit. It waits only for shutdown.
        while !NOTIFIED.load(Acquire) {
            core::hint::spin_loop();
        }
    }
    RETIRED.fetch_add(1, AcqRel);
}

pub(super) fn session(host: &Host) -> Check {
    let topology = user::topology();
    let (root, low) = host.vm.lock().service_roots();
    let mut domain = Domain {
        depth: DEPTH,
        local: true,
        ids: [0; MAX_CPUS],
        count: 0,
        root,
        low,
        hz: host.scale.hz(),
    };
    let mut omit = None;
    for arg in options().text.split_ascii_whitespace() {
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
            domain.count += 1;
        }
    }
    if domain.count == 0 {
        return Err("cannot offline last CPU");
    }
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
    {
        let mut policy = POLICY.lock();
        for &id in domain.cpus() {
            let storage = RINGS[id].try_lock().ok_or("CPU ring already bound")?;
            let (tx, rx) = spin::mutex::MutexGuard::leak(storage).split();
            policy.sender[id] = Some(tx);
            *LANES[id].receiver.lock() = Some(rx);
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
