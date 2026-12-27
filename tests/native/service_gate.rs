// rustc --edition 2024 --test tests/native/service_gate.rs -o /tmp/native-gate
#[path = "../../kernel/arch/src/user/application/threads/parallel/gate.rs"]
mod gate;

use gate::{Counts, Policy, Queue};
use std::{
    sync::{
        Barrier, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc,
    },
    thread::{self, Thread},
    time::Duration,
};

#[test]
fn explicit_policy_names_and_strict_options() {
    assert_eq!(Policy::read("glenda.native.queue=checked"), Ok(None));
    for mode in [Policy::Spin, Policy::Fifo, Policy::Park] {
        let text = format!("quiet glenda.native.service={} -v", mode.name());
        assert_eq!(Policy::read(&text), Ok(Some(mode)));
        assert!(Policy::read(&format!("{text} glenda.native.service=park")).is_err());
    }
    for arg in ["", "off", "PARK", "fifo=1"] {
        assert!(Policy::read(&format!("glenda.native.service={arg}")).is_err());
    }
}

fn forbidden(_: usize) {
    panic!("unexpected IPI");
}

#[test]
fn uncontended_reuse_needs_no_wake() {
    let q = Queue::<4>::new();
    let mut counts = Counts::ZERO;
    for i in 0..4096 {
        let _guard = q.enter(
            i % 4,
            true,
            &mut counts,
            || panic!(),
            || panic!(),
            forbidden,
        );
    }
    assert_eq!((counts.contended, counts.waits, counts.parked), (0, 0, 0));
}

#[test]
fn successors_enter_in_publication_order() {
    const N: usize = 12;
    let q = Queue::<N>::new();
    let mut counts = Counts::ZERO;
    let first = q.enter(0, false, &mut counts, || (), || panic!(), forbidden);
    let order = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for cpu in 1..N {
            let (tx, rx) = mpsc::sync_channel(0);
            let (q, order) = (&q, &order);
            scope.spawn(move || {
                let mut cs = Counts::ZERO;
                let _guard = q.enter(
                    cpu,
                    false,
                    &mut cs,
                    || tx.send(()).unwrap(),
                    || panic!(),
                    forbidden,
                );
                assert_eq!((cs.contended, cs.parked), (1, 0));
                order.lock().unwrap().push(cpu);
            });
            // Tail was exchanged before the callback. The next entrant
            // can now publish even if this one has not linked yet.
            rx.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        drop(first);
    });
    assert_eq!(*order.lock().unwrap(), (1..N).collect::<Vec<_>>());
}

#[test]
fn unrelated_interrupt_and_delayed_delivery_do_not_transfer_ownership() {
    static SENT: AtomicBool = AtomicBool::new(false);
    static FIRED: AtomicBool = AtomicBool::new(false);
    static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
    fn delayed(to: usize) {
        assert_eq!(to, 1);
        FIRED.store(true, SeqCst);
        // The successor has returned from its IRQ handler. It must
        // still wait until the predecessor completes its local send.
        for _ in 0..1000 {
            thread::yield_now();
        }
        SENT.store(true, SeqCst);
    }
    let q = Queue::<2>::new();
    let owner = q.enter(0, true, &mut Counts::default(), || (), || panic!(), delayed);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut cs = Counts::ZERO;
            let _guard = q.enter(
                1,
                true,
                &mut cs,
                || (),
                || {
                    if ATTEMPTS.fetch_add(1, SeqCst) == 0 {
                        return;
                    }
                    while !FIRED.load(SeqCst) {
                        thread::yield_now();
                    }
                },
                forbidden,
            );
            assert!(SENT.load(SeqCst));
            assert_eq!((cs.contended, cs.parked, cs.waits), (1, 1, 2));
        });
        while ATTEMPTS.load(SeqCst) < 2 {
            thread::yield_now();
        }
        drop(owner);
    });
}

#[test]
fn repeated_park_and_handoff_is_exclusive() {
    const N: usize = 8;
    const ROUNDS: usize = 2048;
    static THREADS: [OnceLock<Thread>; N] = [const { OnceLock::new() }; N];
    fn kick(cpu: usize) {
        THREADS[cpu].get().unwrap().unpark();
    }
    let q = Queue::<N>::new();
    let value = AtomicUsize::new(0);
    let inside = AtomicBool::new(false);
    let ready = Barrier::new(N);
    thread::scope(|scope| {
        for cpu in 0..N {
            let (q, ready, inside, value) = (&q, &ready, &inside, &value);
            scope.spawn(move || {
                THREADS[cpu].set(thread::current()).unwrap();
                ready.wait();
                let mut cs = Counts::ZERO;
                for i in 0..ROUNDS {
                    let _guard = q.enter(
                        cpu,
                        true,
                        &mut cs,
                        || (),
                        || thread::park_timeout(Duration::from_millis(100)),
                        kick,
                    );
                    assert!(!inside.swap(true, SeqCst));
                    let count = value.load(SeqCst);
                    if i % 16 == 0 {
                        thread::yield_now();
                    }
                    value.store(count + 1, SeqCst);
                    assert!(inside.swap(false, SeqCst));
                }
                assert!(cs.waits >= cs.parked && cs.parked <= cs.contended);
            });
        }
    });
    assert_eq!(value.load(SeqCst), N * ROUNDS);
}
