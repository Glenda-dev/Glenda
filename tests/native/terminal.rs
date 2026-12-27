// rustc --edition=2024 --test tests/native/terminal.rs -o /tmp/native-terminal
#[path = "../../kernel/arch/src/user/application/threads/parallel/terminal.rs"]
mod terminal;
use std::{
    sync::{
        atomic::{
            AtomicBool, AtomicUsize,
            Ordering::{Acquire, Relaxed, SeqCst},
        },
        mpsc,
    },
    thread,
    time::Duration,
};
use terminal::Terminal;

#[test]
fn ordinary_seals_children_and_late_arrivals_do_not_wait() {
    let phase = Terminal::new();
    let armed = AtomicBool::new(false);
    let stop = AtomicBool::new(false);
    let no_wait = || phase.relax(&armed, &stop, || panic!("unexpected interrupt wait"));
    no_wait();
    phase.draining(2);
    no_wait();
    phase.draining(1);
    stop.store(true, SeqCst);
    no_wait();
    assert!(!armed.load(SeqCst));
}

#[test]
fn unrelated_irq_then_kick_before_wait() {
    let phase = Terminal::new();
    let armed = AtomicBool::new(false);
    let stop = AtomicBool::new(false);
    phase.draining(1);
    let mut calls = 0;
    phase.relax(&armed, &stop, || {
        assert!(armed.load(SeqCst));
        calls += 1;
        match calls {
            1 => (), // unrelated IRQ
            2 => {
                stop.store(true, SeqCst);
                assert!(armed.swap(false, SeqCst)); // kick already pending
            }
            _ => panic!("slept after STOP"),
        }
    });
    assert_eq!(calls, 2);
    assert!(!armed.load(SeqCst));
}

#[test]
fn stop_and_broadcast_from_any_cpu() {
    const N: usize = 4;
    const TIMEOUT: Duration = Duration::from_secs(3);
    for owner in 0..N {
        let phase = Terminal::new();
        phase.draining(1);
        let status = AtomicUsize::new(0);
        let armed = [const { AtomicBool::new(false) }; N];
        let stop = AtomicBool::new(false);
        let (ready, arrivals) = mpsc::channel();
        thread::scope(|scope| {
            let mut irqs = Vec::new();
            for (cpu, flag) in armed.iter().enumerate() {
                let (kick, irq) = mpsc::channel();
                irqs.push(kick);
                if cpu == owner {
                    continue;
                }
                let (phase, stop, status, ready) = (&phase, &stop, &status, ready.clone());
                scope.spawn(move || {
                    phase.relax(flag, stop, || {
                        ready.send(cpu).unwrap();
                        irq.recv_timeout(TIMEOUT).expect("missing final kick");
                    });
                    assert!(stop.load(Acquire));
                    assert_eq!(status.load(Relaxed), owner + 1);
                    assert!(!flag.load(SeqCst));
                });
            }
            // Force all peers into the notification window. The channel
            // retains a kick whether or not the receiver has started to wait.
            for _ in 1..N {
                let cpu = arrivals.recv_timeout(TIMEOUT).unwrap();
                assert!(armed[cpu].load(SeqCst));
            }
            status.store(owner + 1, Relaxed);
            stop.store(true, SeqCst);
            for (cpu, flag) in armed.iter().enumerate() {
                if cpu != owner && flag.swap(false, SeqCst) {
                    irqs[cpu].send(()).unwrap();
                }
            }
        });
    }
}

#[test]
fn stop_races_initial_arm() {
    use std::sync::Barrier;
    let phase = Terminal::new();
    phase.draining(1);
    let armed = AtomicBool::new(false);
    let stop = AtomicBool::new(false);
    let barrier = Barrier::new(2);
    let (kick, irq) = mpsc::channel();
    thread::scope(|scope| {
        let (armed, stop, barrier, phase) = (&armed, &stop, &barrier, &phase);
        scope.spawn(move || {
            for _ in 0..2048 {
                barrier.wait();
                phase.relax(armed, stop, || {
                    irq.recv_timeout(Duration::from_secs(3)).expect("lost wake");
                });
                assert!(stop.load(Acquire));
                assert!(!armed.load(SeqCst));
                barrier.wait(); // join sender before draining a late IRQ
                let _ = irq.try_recv();
            }
        });
        for _ in 0..2048 {
            stop.store(false, SeqCst);
            barrier.wait();
            stop.store(true, SeqCst);
            if armed.swap(false, SeqCst) {
                kick.send(()).unwrap();
            }
            barrier.wait();
        }
    });
}
