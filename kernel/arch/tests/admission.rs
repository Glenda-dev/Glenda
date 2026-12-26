//! Model only the admission boundary. No interrupt vectors, hardware
//! acknowledgements or wall-clock sleeps are executed by this host test.
#![cfg(not(target_os = "none"))]

#[path = "../src/carrier/admission.rs"]
mod admission;

use glenda_core::budget::FirstBudget;
use std::cell::Cell;

#[test]
fn late_first_window_is_charged_before_new_wall_deadline() {
    // 10 MHz, 1 ms quantum, 10 ms period, 250 ms native wall deadline.
    let (mut calendar, end) = FirstBudget::new(0, 10_000_000, 1_000_000, 10_000_000).unwrap();
    let requested = 279_477;
    let irq = 285_000;
    let wall = 2_500_000;
    let snapshot = Cell::new((requested, end));
    let stamp = admission::sample(
        || Some(snapshot.get()),
        || {
            let window = calendar.preempt(irq).unwrap();
            snapshot.set((window.ready, window.expires));
        },
    )
    .unwrap();
    assert_eq!(stamp.overdue, requested - end);
    assert_eq!(irq - requested, 5_523);
    assert_eq!((stamp.now, stamp.end), (2_800_000, 2_805_000));
    assert!(requested + wall <= stamp.now);
    assert!(stamp.now + wall > stamp.end);
    // Retain the half-quantum overrun. No extra credit was created.
    assert_eq!(calendar.preempt(stamp.end - 1), None);
    assert_eq!(calendar.preempt(stamp.end).unwrap().ready, 2_900_000);
}

#[test]
fn valid_window_including_last_tick_is_not_replenished_early() {
    let s = admission::sample(|| Some((99, 100)), || panic!("early")).unwrap();
    assert_eq!((s.now, s.end, s.overdue), (99, 100, 0));
    assert!(admission::sample(|| None, || panic!("reserved")).is_none());
}

#[test]
fn expiration_is_inclusive_and_each_return_rechecks_the_clock() {
    let snapshot = Cell::new((100, 100));
    let s = admission::sample(
        || Some(snapshot.get()),
        || match snapshot.get() {
            (100, 100) => snapshot.set((212, 210)),
            (212, 210) => snapshot.set((300, 308)),
            _ => panic!("extra window"),
        },
    )
    .unwrap();
    assert_eq!((s.now, s.end), (300, 308));
}

#[test]
fn missing_progress_cannot_grant_or_spin_forever() {
    let mut calls = 0;
    let stamp = admission::sample(
        || Some((110, 100)),
        || {
            calls += 1;
            assert!(calls <= 64);
        },
    );
    assert!(stamp.is_none() && calls > 0);
}

#[test]
fn changed_owner_during_service_denies_admission() {
    let snapshot = Cell::new(Some((120, 100)));
    assert!(admission::sample(|| snapshot.get(), || snapshot.set(None)).is_none());
}
