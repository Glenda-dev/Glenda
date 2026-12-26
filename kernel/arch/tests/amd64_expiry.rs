//! Exercise APIC ownership decisions with no MMIO or synthetic IRQ/EOI.
#![cfg(not(target_os = "none"))]

#[path = "../src/carrier/admission.rs"]
mod admission;
#[path = "../src/x86_64/expiry.rs"]
mod expiry;

use glenda_core::budget::FirstBudget;
use std::cell::Cell;

#[test]
fn pending_vector_always_keeps_the_irq_path() {
    for (before, after, expected_cancel) in [(true, true, false), (false, true, true)] {
        let stopped = Cell::new(false);
        let claim = expiry::cancel_due(
            101,
            100,
            100,
            false,
            || if stopped.get() { after } else { before },
            || {
                stopped.set(true);
                Ok(())
            },
        );
        assert_eq!(claim, Ok(false));
        assert_eq!(stopped.get(), expected_cancel);
    }
}

#[test]
fn reject_early_different_disarmed_or_enabled_timer() {
    for (now, end, armed, enabled) in [
        (99, 100, 100, false),
        (100, 100, 90, false),
        (100, 100, 0, false),
        (100, 0, 0, false),
        (100, 100, 100, true),
    ] {
        assert_eq!(
            expiry::cancel_due(
                now,
                end,
                armed,
                enabled,
                || panic!("unexpected IRR read"),
                || panic!("unexpected stop")
            ),
            Ok(false)
        );
    }
}

#[test]
fn cancellation_failure_cannot_settle() {
    assert_eq!(
        expiry::cancel_due(100, 100, 100, false, || false, || Err("cancel")),
        Err("cancel")
    );
}

#[test]
fn due_one_shot_with_no_vector_preserves_full_debt() {
    // Observed deadline and TSC. A still-armed timer and a clear IRR
    // are the modeled condition, not assertions about the original APIC.
    let hz = 2_303_635_400;
    let now = 12_236_023_969;
    let end = 12_235_391_310;
    let start = end - 2_303_636;
    let (mut budget, first) = FirstBudget::new(start, hz, 1_000_000, 10_000_000).unwrap();
    assert_eq!(first, end);
    let snapshot = Cell::new((now, end));
    assert!(admission::sample(|| Some(snapshot.get()), || {}).is_none());
    let mut stops = 0;
    let stamp = admission::sample(
        || Some(snapshot.get()),
        || {
            assert!(
                expiry::cancel_due(
                    now,
                    end,
                    end,
                    false,
                    || false,
                    || {
                        stops += 1;
                        Ok(())
                    }
                )
                .unwrap()
            );
            let actual = now + 1_000;
            let window = budget.preempt(actual).unwrap();
            snapshot.set((window.ready, window.expires));
        },
    )
    .unwrap();
    assert_eq!(stops, 1);
    assert_eq!(stamp.overdue, 632_659);
    assert_eq!(stamp.now, start + 23_036_354);
    assert_eq!(stamp.end - stamp.now, 1_669_976);
}
