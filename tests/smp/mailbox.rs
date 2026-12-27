//! Run via mailbox.py. Real heapless SPSC queues, spin mutex, Lane,
//! capacity, mailbox, IO and shutdown. Simulate the machine, ENV and BLK.
#![allow(dead_code)]
use heapless::spsc::{Consumer, Producer, Queue};
use spin::{Mutex, MutexGuard};
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*},
};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(test)]
mod commit;
mod capacity;
mod idle;
mod io;
mod mailbox;
mod permit;
mod stats;
use mailbox::{Channels, Completion, Duplex};
use permit::{Cursor, Owners, Permit};
use stats::Stats;
include!("lane.rs");

const MAX_CPUS: usize = 256;
const DEPTH: usize = 2;
const WORK: usize = 24000;
type Check<T = ()> = Result<T, &'static str>;
struct Host;
struct Run {
    grant: Permit,
}
enum Work {
    Execute(Run),
    Poll(u64),
}
enum Return {
    Start,
    Cancelled,
    Done(Permit),
}

struct Domain {
    ids: &'static [usize],
    count: usize,
    online: [u64; 4],
    hz: u64,
    depth: usize,
    batch: usize,
    merge: bool,
    work_first: bool,
    tickless: bool,
    poll_ticks: u64,
    root: u64,
    low: u64,
    case: String,
}
impl Domain {
    fn offer(&self) -> bool {
        matches!(self.case.as_str(), "offer" | "join")
    }
    fn cpus(&self) -> &[usize] {
        self.ids
    }
}
static DOMAIN: OnceLock<Domain> = OnceLock::new();
fn domain() -> &'static Domain {
    DOMAIN.get().unwrap()
}
static LANES: [Lane; MAX_CPUS] = [const { Lane::new() }; MAX_CPUS];
static LIVE: [AtomicU64; 65] = [const { AtomicU64::new(0) }; 65];
static CLOSING: AtomicBool = AtomicBool::new(false);
static NOTIFIED: AtomicBool = AtomicBool::new(false);
static SEALED: AtomicU64 = AtomicU64::new(0);
struct Park;
static PARK: OnceLock<Park> = OnceLock::new();
impl Park {
    fn close(&self) -> Check {
        unreachable!()
    }
}
fn fail(e: &str) -> ! {
    panic!("{e}")
}
fn detail(_: std::fmt::Arguments) {}
fn quiesce() {}
mod audit {
    use super::*;
    pub fn park(_: usize) -> Check {
        Ok(())
    }
}
mod barrier {
    pub fn lease() {}
    pub fn empty() -> bool {
        true
    }
}
mod machine {
    use super::*;
    pub static LATE: AtomicBool = AtomicBool::new(false);
    pub fn ticks() -> u64 {
        if LATE.load(Acquire) && CPU.get() == 2 {
            return u64::MAX;
        }
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_nanos() as u64
    }
    pub fn activate(_: u64, _: u64) {}
}
fn write_case() -> Option<(i64, i64)> {
    match std::env::args().nth(2).as_deref() {
        Some("range") => Some((4 << 20, 0)),
        Some("full") => Some((4096, 0)),
        Some("short") => Some((512, -5)),
        Some("failed") => Some((-95, -95)),
        _ => None,
    }
}
fn write_args() -> [u64; 3] {
    if std::env::args().nth(2).as_deref() == Some("range") { [5, 0, 4 << 20] } else { [5, 8192, 4096] }
}
mod resident {
    pub mod block_irq {
        pub fn receives(_: usize) -> bool { true }
        pub fn execute(cpu: usize, args: [u64; 3]) -> i64 {
            let write = crate::write_case();
            let expected = if write.is_some() { crate::write_args() } else { [6, 0, 0] };
            assert_eq!((cpu, args), (0, expected));
            if crate::domain().case == "join" {
                // Complete only after CPU 2 has joined the in-flight transfer.
                crate::until(|| crate::JOINING.load(std::sync::atomic::Ordering::Acquire));
            }
            write.map_or(0, |(result, _)| result)
        }
    }
}
mod cycle {
    use super::*;
    pub fn enabled(i: usize) -> bool {
        domain().ids.contains(&i)
    }
    pub fn checkpoint(_: usize, _: &Domain) -> Check {
        Ok(())
    }
    pub fn shutdown() -> Check {
        Ok(())
    }
    pub fn kick(i: usize) -> Check {
        assert!(enabled(i));
        SIGNAL[i].store(true, Release);
        CPUS[i].get().unwrap().unpark();
        if domain().case == "finish" && i == 1 {
            // The new owner reaches finish before the old sender returns.
            until(|| CLOSING.load(Acquire));
            STAGE.store(3, Release);
        }
        Ok(())
    }
}

static CPUS: [OnceLock<thread::Thread>; MAX_CPUS] = [const { OnceLock::new() }; MAX_CPUS];
static SIGNAL: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
static PARKED: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
static JOINING: AtomicBool = AtomicBool::new(false);
static STAGE: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicUsize = AtomicUsize::new(0);
thread_local! {static CPU:std::cell::Cell<usize>=const{std::cell::Cell::new(MAX_CPUS)};}
mod smp {
    use super::*;
    // One-bit notification with early delivery and hardware coalescing.
    // The external process watchdog is the only timeout.
    pub fn wait_notification(i: usize) -> Check {
        PARKED[i].store(true, SeqCst);
        while !SIGNAL[i].swap(false, AcqRel) {
            thread::park();
        }
        if domain().case == "offer" && i == 2 {
            // Take the receipt only after the storage worker finished.
            until(|| io::ready(1));
        }
        PARKED[i].store(false, SeqCst);
        Ok(())
    }
    pub fn idle(i: usize, _: u64) -> Check {
        assert_eq!((domain().case.as_str(), i), ("join", 2));
        JOINING.store(true, Release);
        wait_notification(i)?;
        // Model a descheduled waiter. The worker published DONE before
        // this CPU's first clock sample past the watchdog.
        if std::env::args().nth(2).as_deref() == Some("late") {
            until(|| io::ready(1));
            machine::LATE.store(true, Release);
        }
        Ok(())
    }
}
fn until(f: impl Fn() -> bool) {
    while !f() {
        thread::yield_now()
    }
}

// Suspend CPU 0 immediately before the real try_lock, then immediately
// after acquisition. No mutex, queue or notification state is fabricated.
struct Gate(Mutex<Policy>);
static POLICY: Gate = Gate(Mutex::new(Policy::new()));
impl Gate {
    fn is_locked(&self) -> bool {
        self.0.is_locked()
    }
    fn try_lock(&self) -> Option<MutexGuard<'_, Policy>> {
        if domain().case == "finish" && CPU.get() == 0 && STAGE.load(SeqCst) == 0 {
            let guard = self.0.try_lock().unwrap();
            STAGE.store(1, SeqCst);
            until(|| PARKED[1].load(SeqCst));
            STAGE.store(2, SeqCst);
            return Some(guard);
        }
        if domain().offer()
            && CPU.get() == 0
            && STAGE.compare_exchange(0, 1, SeqCst, SeqCst).is_ok()
        {
            // 1 has serviced 0 and 1, and its handoff found 2 still running.
            until(|| PARKED[1].load(SeqCst));
            assert_eq!(LANES[0].pending.load(Acquire), 0);
            assert!(io::offered(0));
            let guard = self.0.try_lock().unwrap();
            STAGE.store(2, SeqCst);
            until(|| PARKED[2].load(SeqCst));
            assert_eq!(LANES[2].pending.load(Acquire), 1);
            return Some(guard);
        }
        self.0.try_lock()
    }
}

struct Policy {
    sender: [Option<Producer<'static, Work>>; MAX_CPUS],
    receiver: [Option<Consumer<'static, Completion>>; MAX_CPUS],
    capacity: capacity::Capacity,
    last: usize,
    drain: usize,
    total: usize,
    seen: [u64; MAX_CPUS],
    owners: Owners,
}
impl Policy {
    const fn new() -> Self {
        Self {
            sender: [const { None }; MAX_CPUS],
            receiver: [const { None }; MAX_CPUS],
            capacity: capacity::Capacity::new([0; 4], 0, 2),
            last: MAX_CPUS,
            drain: 0,
            total: 0,
            seen: [0; MAX_CPUS],
            owners: Owners::new(),
        }
    }
    fn drained(&self) -> bool {
        CLOSING.load(Acquire) && LIVE.iter().all(|v| v.load(Acquire) == 0)
    }
    fn issue(&mut self, cpu: usize, slot: usize) -> Check {
        let grant = self.owners.issue(slot, slot as u64, 4096, cpu, u64::MAX)?;
        assert_eq!(LIVE[slot].swap(grant.decision, AcqRel), 0);
        self.enqueue(cpu, Work::Execute(Run { grant }))
    }
    fn service(&mut self, _: &Host, id: usize, d: &Domain, r: Return) -> Check<bool> {
        match r {
            Return::Start => {
                let initial = if d.offer() { 1 } else { d.depth };
                for (index, &cpu) in d.cpus().iter().enumerate() {
                    for i in 1..=initial {
                        self.issue(cpu, index * d.depth + i)?
                    }
                }
            }
            Return::Cancelled => panic!("unexpected cancellation"),
            Return::Done(grant) => {
                self.owners.collect(grant, grant)?;
                assert_eq!(LIVE[grant.slot].swap(0, AcqRel), grant.decision);
                self.seen[id] += 1;
                assert_eq!(grant.cpu, id);
                assert_eq!(
                    grant.decision >> 8,
                    self.seen[id],
                    "wrong lane or SPSC order"
                );
                self.total += 1;
                if self.total == 1 && d.case == "single" {
                    if let Some((_, expected)) = write_case() {
                        assert_eq!(io::write(self.last, write_args()[1], write_args()[2]), expected);
                        assert!(io::empty());
                    }
                }
                match d.case.as_str() {
                    "finish" => {
                        assert_eq!(self.last, id);
                        return Ok(id == 1);
                    }
                    "offer" | "join" => {
                        assert_eq!(self.total, id + 1);
                        if id == 0 {
                            assert_eq!(self.last, 1);
                            let token = if write_case().is_some() {
                                io::write(self.last, write_args()[1], write_args()[2])
                            } else {
                                io::flush(self.last)
                            };
                            assert_eq!(token, 1);
                        }
                        if id == 2 {
                            assert_eq!(self.last, 2);
                            assert_eq!(io::join(self.last, 1), write_case().map_or(0, |(_, e)| e));
                            return Ok(true);
                        }
                    }
                    "rotate" => {
                        assert_eq!(self.last, 0);
                        assert_eq!(id, d.ids[(self.total - 1) % d.count]);
                        return Ok(self.total == d.count * d.depth);
                    }
                    _ => {
                        self.issue(id, grant.slot)?;
                        if self.total == WORK {
                            // Model exit_group overtaking issued and queued permits.
                            for slot in 1..LIVE.len() {
                                self.owners.cancel(slot);
                                LIVE[slot].store(0, Release);
                            }
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }
}

fn worker(cpu: usize, mut ch: Channels) {
    CPU.set(cpu);
    CPUS[cpu].set(thread::current()).unwrap();
    let d = domain();
    until(|| d.cpus().iter().all(|&i| CPUS[i].get().is_some()));
    let lane = &LANES[cpu];
    let mut cursor = Cursor::default();
    let mut seq = 0;
    let mut prev = 0;
    while let Some(work) = ch.next(&Host, cpu, lane, d, &mut prev).unwrap() {
        let Work::Execute(Run { grant }) = work else {
            unreachable!()
        };
        cursor.admit(cpu, grant).unwrap();
        seq += 1;
        assert_eq!(grant.decision >> 8, seq);
        if d.offer() && cpu == 2 {
            until(|| STAGE.load(SeqCst) == 2)
        }
        if d.case == "finish" && cpu == 1 {
            until(|| STAGE.load(SeqCst) == 1)
        }
        ch.complete(lane, Return::Done(grant)).unwrap();
        if seq == 1 && !d.offer() && !matches!(d.case.as_str(), "finish" | "rotate") {
            READY.fetch_add(1, AcqRel);
            until(|| READY.load(Acquire) == d.count)
        }
        if d.offer() && cpu == 1 {
            until(|| STAGE.load(SeqCst) == 1)
        }
        if d.case == "rotate" && seq == 2 {
            READY.fetch_add(1, AcqRel);
            if cpu == 0 {
                until(|| READY.load(Acquire) == d.count)
            } else {
                until(|| CLOSING.load(Acquire))
            }
        }
    }
    ch.retire(cpu, lane, &mut cursor, d).unwrap();
}
fn main() {
    let case = std::env::args().nth(1).unwrap();
    let ids: &[usize] = match case.as_str() {
        "offer" | "join" => &[0, 1, 2],
        "finish" => &[0, 1],
        "single" => &[0],
        _ => &[0, 2, 63, 64, 127, 129, 191, 255],
    };
    let mut online = [0; 4];
    for &id in ids {
        online[id / 64] |= 1 << (id % 64)
    }
    let count = ids.len();
    let d = DOMAIN.get_or_init(|| Domain {
        ids,
        online,
        count,
        depth: if matches!(case.as_str(), "finish" | "join" | "depth1") {
            1
        } else {
            2
        },
        batch: match case.as_str() {
            "join" => 2,
            "finish" => 1,
            "rotate" => 16,
            "depth1" => 1,
            _ => 4,
        },
        work_first: matches!(case.as_str(), "rotate" | "workfirst"),
        merge: case != "unmerged",
        tickless: true,
        poll_ticks: 0,
        root: 0,
        low: 0,
        hz: 1_000_000_000,
        case,
    });
    let mut p = POLICY.0.lock();
    p.capacity = capacity::Capacity::new(online, count, d.depth);
    let channels: Vec<_> = ids
        .iter()
        .map(|&id| (id, Box::leak(Box::new(Duplex::new())).split(&mut p, id)))
        .collect();
    drop(p);
    mailbox::start(&Host, 0, d).unwrap();
    thread::scope(|s| {
        for (id, ch) in channels {
            s.spawn(move || worker(id, ch));
        }
        if d.offer() {
            let start = Instant::now();
            while !CLOSING.load(Acquire) {
                if start.elapsed() > Duration::from_secs(2) {
                    eprintln!(
                        "stalled: stage={} parked={:?} pending={:?} lock={} flush_done={}",
                        STAGE.load(Acquire),
                        ids.iter()
                            .map(|&i| PARKED[i].load(Acquire))
                            .collect::<Vec<_>>(),
                        ids.iter()
                            .map(|&i| LANES[i].pending.load(Acquire))
                            .collect::<Vec<_>>(),
                        POLICY.is_locked(),
                        io::ready(1)
                    );
                    std::process::exit(3)
                }
                thread::yield_now()
            }
        }
    });
    assert!(NOTIFIED.load(Acquire));
    let p = POLICY.0.lock();
    let mut discarded = 0;
    let mut remote = 0;
    for &i in ids {
        let stats = &LANES[i].stats;
        discarded += stats.delivery.discarded.load(Acquire);
        remote += stats.remote.load(Acquire);
        assert!(stats.max_batch.load(Acquire) <= d.batch as u64);
        assert!(p.seen[i] > 0);
    }
    match d.case.as_str() {
        "offer" | "join" => assert_eq!(
            (p.total, remote, discarded, JOINING.load(Acquire)),
            (3, 1, 0, d.case == "join")
        ),
        "finish" => assert_eq!((p.total, STAGE.load(Acquire)), (2, 3)),
        "rotate" => assert_eq!((p.total, remote), (16, 14)),
        _ => assert_eq!((p.total, discarded as usize), (WORK, count * d.depth)),
    }
    println!(
        "{} served={} remote={remote} discarded={discarded}",
        d.case, p.total
    );
}
