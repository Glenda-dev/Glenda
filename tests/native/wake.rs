// rustc --edition=2024 -O --test tests/native/wake.rs -o /tmp/native-wake
#[path = "../../kernel/arch/src/user/application/threads/parallel/wake_claim.rs"]
mod wake;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

fn exchange(armed: &AtomicBool) -> bool {
    armed.swap(false, SeqCst)
}

fn choose<const N: usize>(
    mut mask: u64,
    cpu: usize,
    mut count: usize,
    claim: impl Fn(&AtomicBool) -> bool,
) -> (u64, u64) {
    let mut sent = 0;
    for i in 0..N {
        if count == 0 {
            break;
        }
        if i == cpu {
            continue;
        }
        let bit = 1 << i;
        let a = AtomicBool::new(mask & bit != 0);
        if claim(&a) {
            sent |= bit;
            count -= 1;
        }
        if !a.load(SeqCst) {
            mask &= !bit;
        }
    }
    (sent, mask)
}

#[test]
fn identical_order_and_wake_budget() {
    for mask in 0..256 {
        for cpu in 0..8 {
            for count in 0..10 {
                assert_eq!(
                    choose::<8>(mask, cpu, count, exchange),
                    choose::<8>(mask, cpu, count, wake::claim)
                );
            }
        }
    }
}

// Enumerate all SC cuts of publication, conditional claim and the IRQ.
// There is one new ready job for this CPU. A prior alarm IRQ can retire
// the previous sleep just before the same CPU tries to park again.
#[derive(Clone, Copy, Default)]
struct Cut {
    armed: bool,
    ready: bool,
    waiting: bool,
    pending: bool,
    seen: bool,
    claimed: bool,
}
impl Cut {
    fn visit(mut self, producer: u8, sleeper: u8) -> usize {
        if producer == 4 && sleeper == 3 {
            assert!(!self.waiting || self.pending, "lost kick");
            return 1;
        }
        let mut n = 0;
        if producer < 4 {
            let mut p = self;
            match producer {
                0 => p.ready = true,
                1 => p.seen = p.armed,
                2 => {
                    if p.seen {
                        p.claimed = std::mem::take(&mut p.armed);
                    }
                }
                _ => p.pending = p.claimed,
            }
            n += p.visit(producer + 1, sleeper);
        }
        if sleeper < 3 {
            match sleeper {
                0 => self.armed = false,
                1 => self.armed = true,
                _ => self.waiting = !self.ready,
            }
            n += self.visit(producer, sleeper + 1);
        }
        n
    }
}

#[test]
fn alarm_return_and_rearm() {
    for armed in [false, true] {
        assert_eq!(
            Cut {
                armed,
                ..Cut::default()
            }
            .visit(0, 0),
            35
        );
    }
}

#[test]
fn publication_races_arm() {
    use std::{sync::Barrier, thread};
    let armed = AtomicBool::new(false);
    let ready = AtomicBool::new(false);
    let sleeps = AtomicBool::new(false);
    let rendezvous = Barrier::new(2);
    thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..4096 {
                rendezvous.wait();
                armed.store(true, SeqCst);
                sleeps.store(!ready.load(SeqCst), SeqCst);
                rendezvous.wait();
            }
        });
        let mut missed = 0;
        for _ in 0..4096 {
            armed.store(false, SeqCst);
            ready.store(false, SeqCst);
            rendezvous.wait();
            ready.store(true, SeqCst);
            let kick = wake::claim(&armed);
            rendezvous.wait();
            missed += usize::from(!kick && sleeps.load(SeqCst));
        }
        assert_eq!(missed, 0);
    })
}
