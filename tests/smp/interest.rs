//! Host regression tests for the actual negative wait directory.
#[path = "../../kernel/arch/src/resident/parallel/interest.rs"]
mod interest;
use interest::Directory;
use std::sync::{
    Barrier,
    atomic::{
        AtomicU32,
        Ordering::{Relaxed, SeqCst},
        fence,
    },
};

const X: u64 = 0x1000;
const Y: u64 = X + 4;
const COLLISION: u64 = Y + 512;

#[test]
fn overlapping_slots_and_moves() {
    let d = Directory::new();
    assert_eq!(d.insert(0, X), Err(-22));
    assert_eq!(d.insert(65, X), Err(-22));
    assert_eq!(d.insert(1, X + 1), Err(-22));
    assert!(d.consistent(0) && d.empty(X) && d.empty(Y));
    for i in 1..=64 {
        d.insert(i, X).unwrap();
        d.insert(i, X).unwrap();
    }
    assert!(d.consistent(!0) && !d.empty(X) && d.empty(Y));
    d.insert(64, Y).unwrap();
    assert!(!d.empty(X) && !d.empty(Y) && !d.empty(COLLISION));
    d.release(u64::MAX >> 1);
    assert!(d.empty(X) && d.consistent(1 << 63));
    d.insert(64, COLLISION).unwrap();
    assert!(!d.empty(Y));
    d.release(u64::MAX);
    d.release(u64::MAX);
    assert!(d.empty(X) && d.empty(Y) && d.consistent(0));
}

#[test]
fn publication_before_value_check() {
    let d = Directory::new();
    let word = AtomicU32::new(0);
    let hit = AtomicU32::new(0);
    let phase = Barrier::new(2);
    const N: usize = 8192;
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..N {
                phase.wait();
                word.store(1, Relaxed);
                hit.store(u32::from(d.empty(X)), Relaxed);
                phase.wait();
            }
        });
        for _ in 0..N {
            d.release(1);
            word.store(0, Relaxed);
            phase.wait();
            d.insert(1, X).unwrap();
            fence(SeqCst);
            let value = word.load(Relaxed);
            phase.wait();
            assert!(value == 1 || hit.load(Relaxed) == 0);
        }
    });
}

#[test]
fn a_move_cannot_lose_both_ordered_wakes() {
    let d = Directory::new();
    let phase = Barrier::new(2);
    let missed = AtomicU32::new(0);
    const N: usize = 8192;
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..N {
                phase.wait();
                if d.empty(X) && d.empty(Y) {
                    missed.store(1, Relaxed);
                }
                phase.wait();
            }
        });
        for _ in 0..N {
            d.insert(33, X).unwrap();
            phase.wait();
            d.insert(33, Y).unwrap();
            phase.wait();
        }
    });
    assert_eq!(missed.load(Relaxed), 0);
    assert!(d.consistent(1 << 32));
}
