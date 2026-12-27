#[path = "../../kernel/arch/src/user/application/threads/parallel/deadlines.rs"]
mod deadlines;
use deadlines::Deadlines;

#[test]
fn insertion_replacement_and_reuse() {
    let mut q = Deadlines::new();
    q.set(63, 1000);
    q.set(0, 1000);
    q.set(2, 40);
    assert_eq!(q.next(), 40);
    assert_eq!(q.due(39, 1), 0);
    assert_eq!(q.due(40, 1), 4);
    q.set(2, 3000);
    assert_eq!(q.next(), 1000);
    q.set(63, u64::MAX);
    assert_eq!(q.due(1000, 1), 1);
    q.set(0, u64::MAX);
    assert_eq!(q.next(), 3000);
    q.set(2, u64::MAX);
    assert_eq!(q.next(), u64::MAX);
}

#[test]
fn periodic_scan_does_not_reset_word_deadline() {
    let mut q = Deadlines::new();
    q.set(63, 0);
    q.set(4, 13);
    assert_eq!(q.due(9, 5), 1 << 63);
    assert_eq!(q.next(), 13);
    assert_eq!(q.due(13, 5), 16);
    q.set(4, u64::MAX);
    assert_eq!(q.next(), 14);
    q.set(1, 14);
    assert_eq!(q.due(14, 5), 1 << 63 | 2);
    q.set(63, u64::MAX);
    q.set(1, u64::MAX);
    assert_eq!(q.next(), u64::MAX);
}
