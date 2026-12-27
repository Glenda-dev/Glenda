//! Standalone x86_64 host harness. Run through cycle_event.py.
#![allow(dead_code)]
mod ipi;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::thread;
const MAX_CPUS: usize = 1;
struct Cpu {
    index: u32,
    hwid: u64,
    flags: u8,
}
struct BootInfo<'a>(&'a [Cpu]);
impl BootInfo<'_> {
    fn clock_hz(&self) -> u64 {
        1_000_000_000
    }
    fn cpus(&self) -> impl Iterator<Item = &Cpu> {
        self.0.iter()
    }
}

mod machine {
    use super::*;
    type Result = std::result::Result<(), &'static str>;
    pub static PENDING: AtomicBool = AtomicBool::new(false);
    pub static ENTER: AtomicUsize = AtomicUsize::new(0);
    pub static HOLD: AtomicBool = AtomicBool::new(false);
    pub static FAIL: AtomicBool = AtomicBool::new(false);
    pub static LATE: AtomicBool = AtomicBool::new(false);
    pub static MERGES: AtomicUsize = AtomicUsize::new(0);
    pub fn ticks() -> u64 {
        static CLOCK: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        CLOCK
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_nanos() as u64
    }
    pub fn ipi_index() -> usize {
        0
    }
    pub fn ipi_valid(id: u64) -> bool {
        id == 7
    }
    pub fn arm_timer(_: u64) -> Result {
        panic!("park armed a timer")
    }
    pub fn stop_timer() -> Result {
        panic!("unexpected timer operation")
    }
    pub fn retire_boot_irq() -> Result {
        panic!("unexpected timer retire")
    }
    pub fn complete_kick() {}
    pub fn send_kick(id: u64, _hz: u64) -> Result {
        assert_eq!(id, 7);
        if FAIL.load(Acquire) {
            return Err("hardware failure");
        }
        let seen = ipi::kick_counts(0).0;
        if PENDING.swap(true, AcqRel) {
            MERGES.fetch_add(1, Relaxed);
        }
        // Force actual receipt before the mock hardware call returns.
        if LATE.load(Acquire) {
            until(|| ipi::kick_counts(0).0 != seen)
        }
        Ok(())
    }
    pub fn wait_irq() -> Result {
        ENTER.fetch_add(1, Release);
        until(|| !HOLD.load(Acquire));
        // A wake without pending state is spurious.
        if PENDING.swap(false, AcqRel) {
            ipi::kernel_kick(0)
        } else {
            thread::yield_now()
        }
        Ok(())
    }
}
fn until(mut f: impl FnMut() -> bool) {
    let start = machine::ticks();
    while !f() {
        assert!(machine::ticks() - start < 3_000_000_000);
        thread::yield_now()
    }
}
fn parked(scenario: &str) {
    use machine::*;
    let park = ipi::Park::new(0);
    assert!(park.wait(1).is_err());
    assert!(ipi::kick(0).is_err());
    if scenario == "closed" {
        park.close().unwrap();
        park.wait(0).unwrap();
        assert_eq!(park.counts(), [0, 0, 0, 1]);
        assert_eq!(ENTER.load(Acquire), 0);
    } else {
        HOLD.store(scenario == "pending", Release);
        LATE.store(scenario == "early-irq", Release);
        PENDING.store(scenario == "stale", Release);
        thread::scope(|s| {
            let receiver = s.spawn(|| park.wait(0));
            if scenario != "race" {
                until(|| ENTER.load(Acquire) > usize::from(scenario != "pending"));
                assert!(!receiver.is_finished());
                assert!(ipi::kick(0).is_err());
            }
            park.close().unwrap();
            if scenario == "pending" {
                assert!(PENDING.load(Acquire));
                assert!(!receiver.is_finished());
                HOLD.store(false, Release);
            }
            receiver.join().unwrap().unwrap();
        });
        let cancelled = park.counts() == [0, 0, 0, 1];
        if cancelled {
            assert_eq!(scenario, "race");
        } else {
            assert_eq!(park.counts(), [1, 1, 1, 0]);
        }
        assert_eq!(
            ipi::kick_counts(0),
            (u64::from(!cancelled) + u64::from(scenario == "stale"), 0)
        );
    }
    assert!(ipi::kick(0).is_err());
    assert!(!PENDING.load(Acquire));
}

fn main() {
    use machine::*;
    let scenario = std::env::args().nth(1).unwrap();
    ipi::cache(&BootInfo(&[Cpu {
        index: 0,
        hwid: 7,
        flags: 2,
    }]));
    if let Some(kind) = scenario.strip_prefix("park-") {
        return parked(kind);
    }
    ipi::online(0).unwrap();
    ipi::wait_notification(0).unwrap();
    assert_eq!(ENTER.load(Acquire), 1); // spurious return must not loop
    let ctl = ipi::Control::new(0);
    let ack = AtomicUsize::new(0);
    let closing = AtomicBool::new(false);
    ipi::kick(0).unwrap(); // coalesce old work with final sentinel
    ctl.seal().unwrap();
    assert_eq!(MERGES.load(Acquire), 1);
    assert!(!PENDING.load(Acquire));
    assert!(ipi::kick(0).is_err());
    if scenario == "cancel" {
        closing.store(true, SeqCst);
        ctl.close().unwrap();
        ctl.wait(1, &ack, &closing).unwrap();
        ipi::online(0).unwrap();
        ctl.wait(2, &ack, &closing).unwrap();
        assert_eq!(ctl.counts(), [0, 0, 0, 2]);
        assert!(ipi::kick(0).is_err());
        return;
    }
    let early = scenario == "before";
    HOLD.store(early, Release);
    if scenario == "during" {
        PENDING.store(true, Release)
    }
    LATE.store(scenario == "late", Release);
    thread::scope(|s| {
        let receiver = s.spawn(|| {
            let r = ctl.wait(1, &ack, &closing);
            if scenario == "failure" {
                assert!(r.is_err());
                return;
            }
            r.unwrap();
            HOLD.store(early, Release);
            ipi::online(0).unwrap();
            assert!(ipi::kick(0).is_err());
            ctl.wait(2, &ack, &closing).unwrap();
        });
        until(|| ack.load(Acquire) == 1);
        if scenario == "failure" {
            FAIL.store(true, Release);
            assert!(ctl.restart().is_err());
            assert!(ctl.close().is_err());
            assert!(ctl.release().is_err());
            PENDING.store(true, Release); // late delivery cannot revive this lane
        } else if scenario == "shutdown" {
            until(|| ENTER.load(Acquire) > 2);
            closing.store(true, SeqCst);
            ctl.close().unwrap();
        } else {
            if scenario == "during" {
                until(|| ipi::kick_counts(0).0 >= 2 && ENTER.load(Acquire) > 3)
            }
            ctl.restart().unwrap();
            assert!(ctl.restart().is_err());
            HOLD.store(false, Release);
            until(|| ack.load(Acquire) == 2);
            assert!(ipi::kick(0).is_err());
            ctl.release().unwrap();
            if early {
                ipi::kick(0).unwrap();
                assert_eq!(MERGES.load(Acquire), 2);
                HOLD.store(false, Release);
            }
        }
        receiver.join().unwrap();
    });
    if scenario == "failure" {
        assert_eq!(ctl.counts(), [0, 0, 1, 0]);
        assert!(ipi::kick(0).is_err());
    } else if scenario == "shutdown" {
        assert_eq!(ctl.counts(), [1, 1, 1, 1]);
        assert!(ipi::kick(0).is_err());
    } else {
        assert_eq!(ctl.counts(), [2, 2, 2, 0]);
        assert!(ctl.release().is_err());
        assert!(!PENDING.load(Acquire));
        ipi::offline(0).unwrap();
    }
}
