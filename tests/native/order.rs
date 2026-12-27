// rustc --edition 2024 --test tests/native/order.rs -o /tmp/native-order
#[path = "../../kernel/arch/src/user/application/resident/wait/order.rs"]
mod order;
use order::Order;
#[test]
fn oldest_registration_wins_even_if_highest_slot() {
    let mut q = Order::new();
    for slot in [64, 3, 5, 1] {
        q.append(slot)
    }
    assert_eq!(q.entries(), &[64, 3, 5, 1]);
    let observed = q;
    for &moved in observed.entries().iter().take(2) {
        q.append(moved.into());
    }
    assert_eq!(q.entries(), &[5, 1, 64, 3]);
    // A timeout, cancellation and slot reuse cannot resurrect the old
    // registration or overtake an earlier waiter at the destination.
    q.remove(1);
    q.remove(64);
    q.remove(1);
    q.append(1);
    assert_eq!(q.entries(), &[5, 3, 1]);
}

#[test]
fn all_slots_can_requeue_without_extra_capacity() {
    let mut q = Order::new();
    for slot in (1..=64).rev() {
        q.append(slot)
    }
    for _ in 0..64 {
        let observed = q;
        for &slot in observed.entries() {
            q.append(slot.into())
        }
        assert_eq!(q.entries(), observed.entries());
        let first = usize::from(q.entries()[0]);
        q.remove(first);
        q.append(first);
    }
    assert_eq!(q.entries(), (1..=64).rev().collect::<Vec<_>>().as_slice());
}
