// rustc --edition 2024 --test tests/native/resume.rs -o /tmp/native-resume
#[path = "../../kernel/arch/src/smp/permit.rs"]
mod permit;
#[path = "../../kernel/arch/src/user/application/threads/parallel/resume.rs"]
mod resume;
use resume::{Counts, Waiters};
use std::sync::Barrier;

#[test]
fn only_standalone_and_round() {
    for standalone in [false, true] {
        for hint in [false, true] {
            for args in ["", "glenda.native.resume=off"] {
                assert_eq!(resume::enabled(args, standalone, hint), Ok(false));
            }
            let on = resume::enabled("glenda.native.resume=local", standalone, hint);
            if standalone && !hint {
                assert_eq!(on, Ok(true));
            } else {
                assert!(on.is_err());
            }
        }
    }
    for args in [
        "glenda.native.resume=on",
        "glenda.native.resume=local glenda.native.resume=off",
    ] {
        assert!(resume::enabled(args, true, false).is_err());
    }
}
#[test]
fn every_refusal_preserves_the_queue_turn() {
    let waiters = Waiters::new();
    let mut totals = Counts::ZERO;
    for mask in 0..32 {
        let _pending = (mask & 16 != 0).then(|| waiters.join());
        let accepted = totals.allow(
            mask & 1 != 0,
            mask & 2 != 0,
            &waiters,
            mask & 4 != 0,
            mask & 8 != 0,
        );
        assert_eq!(accepted, mask == 0);
    }
    assert_eq!(
        [
            totals.resumed,
            totals.limit,
            totals.ready,
            totals.service,
            totals.due,
            totals.interrupted
        ],
        [1, 16, 2, 1, 4, 8]
    );
}
#[test]
fn service_handoff_gap_with_several_contenders() {
    let waiters = Waiters::new();
    let joined = Barrier::new(2);
    let release = Barrier::new(2);
    let mut totals = Counts::ZERO;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _pending = waiters.join();
            joined.wait();
            release.wait();
        });
        let second = waiters.join();
        joined.wait();
        assert!(!totals.allow(false, false, &waiters, false, false));
        drop(second);
        assert!(!totals.allow(false, false, &waiters, false, false));
        release.wait();
    });
    assert!(totals.allow(false, false, &waiters, false, false));
}
#[test]
fn same_time_slice_fresh_permits_then_normal_round() {
    let mut owners = permit::Owners::new();
    let waiters = Waiters::new();
    let mut totals = Counts::ZERO;
    for cpu in [0, 3, 7, 255] {
        let mut here = permit::Cursor::default();
        let first = owners.issue(64, 77, 4096, cpu, 500).unwrap();
        here.admit(cpu, first).unwrap();
        owners.collect(first, first).unwrap();
        assert!(totals.allow(false, false, &waiters, false, false));
        let next = owners
            .issue(first.slot, first.tid, first.root, cpu, first.deadline)
            .unwrap();
        assert!(owners.owns(next));
        #[cfg(debug_assertions)]
        assert_eq!(owners.current(64), Some(next));
        assert_ne!(next.decision, first.decision);
        assert_eq!(next.deadline, first.deadline);
        here.admit(cpu, next).unwrap();
        assert!(owners.collect(next, first).is_err());
        owners.collect(next, next).unwrap();
        assert!(!totals.allow(true, false, &waiters, false, false));
        assert!(!owners.owns(next));
    }
}
