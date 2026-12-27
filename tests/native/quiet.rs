// Compile directly with rustc --edition 2024 --test.
#[path = "../../kernel/arch/src/user/application/threads/parallel/quiet.rs"]
mod quiet;
use quiet::Answers;
use std::sync::Barrier;

#[test]
fn signal_before_during_and_after_empty_query() {
    // Recreate each cut without relying on host scheduling. The service
    // writer is normally serialized, including during the op 87 query.
    let q = Answers::<2>::new();
    let mut old = q.revision();
    q.empty(1, 1, old);
    let pending = q.sample(0, 1).unwrap();
    let odd = q.before(85, 2).unwrap();
    assert_eq!(odd & 1, 1);
    assert!(!q.confirm(pending));
    assert!(q.sample(0, 1).is_none());
    assert_eq!(q.before(87, 1), None);
    q.empty(1, 1, old);
    q.empty(1, 1, q.revision());
    assert!(q.sample(0, 1).is_none());
    q.after(odd);
    q.empty(1, 1, old);
    assert!(q.sample(0, 1).is_none());
    old = q.revision();
    assert_eq!(old & 1, 0);
    q.before(87, 1);
    // A stale result may arrive even after a new writer has finished.
    let odd = q.before(85, 1).unwrap();
    q.after(odd);
    q.empty(1, 1, old);
    assert!(q.sample(0, 1).is_none());
    q.empty(1, 1, q.revision());
    assert!(q.confirm(q.sample(0, 1).unwrap()));
}

#[test]
fn invalidation_precedes_publication_and_slot_reuse() {
    let q = Answers::<2>::new();
    q.empty(1, 1, q.revision());
    q.empty(2, 2, q.revision());
    let ack = q.sample(1, 2).unwrap();
    assert!(q.before(87, 2).is_none());
    assert!(!q.confirm(ack));
    assert!(q.sample(1, 2).is_none());
    assert!(q.confirm(q.sample(0, 1).unwrap()));
    q.empty(2, 2, q.revision());
    let ack = q.sample(1, 2).unwrap();
    for op in [82, 81] {
        let odd = q.before(op, 2).unwrap();
        q.after(odd);
    }
    assert!(q.sample(1, 66).is_none());
    q.empty(2, 66, q.revision());
    assert!(!q.confirm(ack));
    assert!(q.sample(1, 2).is_none());
    assert!(q.confirm(q.sample(1, 66).unwrap()));
    for (op, slot) in [(87, 0), (87, 3), (89, 2), (17, 0), (191, 0)] {
        let ack = q.sample(1, 66).unwrap();
        let odd = q.before(op, slot).unwrap();
        assert!(!q.confirm(ack));
        q.after(odd);
        q.empty(2, 66, q.revision());
    }
}

#[test]
fn stale_answer_cannot_cover_new_signal() {
    let table = Answers::<2>::new();
    let step = Barrier::new(2);
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..64 {
                step.wait();
                let odd = table.before(85, 1).unwrap();
                step.wait();
                step.wait();
                table.after(odd);
                step.wait();
            }
        });
        for _ in 0..64 {
            let old = table.revision();
            table.empty(1, 1, old);
            let ack = table.sample(0, 1).unwrap();
            table.before(87, 2);
            step.wait();
            step.wait();
            // The ACK was admitted before mutation. The negative answer
            // for the second thread was sampled before the same mutation.
            assert!(!table.confirm(ack));
            table.empty(2, 2, old);
            assert!(table.sample(1, 2).is_none());
            step.wait();
            step.wait();
            table.empty(2, 2, old);
            assert!(table.sample(1, 2).is_none());
            table.empty(2, 2, table.revision());
            assert!(table.confirm(table.sample(1, 2).unwrap()));
        }
    });
}
