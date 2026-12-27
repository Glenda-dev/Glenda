//! Snapshot sleeping CPUs without adding a periodic tick.
#[path = "../../kernel/arch/src/resident/parallel/idle.rs"]
mod idle;
use idle::Idle;

#[test]
fn disjoint_sleeps_and_live_samples() {
    let total = Idle::new();
    assert_eq!(total.ticks(|| panic!("running CPU")), 0);
    total.enter(100);
    assert_eq!(total.ticks(|| 105), 5);
    assert_eq!(total.ticks(|| 127), 27);
    total.exit(128);
    assert_eq!(total.ticks(|| 1200), 28);
    total.enter(1300);
    assert_eq!(total.ticks(|| 1301), 29);
    total.exit(1317);
    assert_eq!(total.ticks(|| 1500), 45);
}

#[test]
fn high_counter_and_wrap() {
    let total = Idle::new();
    total.enter((1 << 63) - 2);
    assert_eq!(total.ticks(|| (1 << 63) + 4), 6);
    total.exit((1 << 63) + 14);
    total.enter(u64::MAX - 9);
    assert_eq!(total.ticks(|| 5), 31);
    total.exit(20);
    assert_eq!(total.ticks(|| 32), 46);
}

#[test]
fn exit_while_a_reader_samples_the_counter() {
    let total = Idle::new();
    total.enter(90);
    assert_eq!(
        total.ticks(|| {
            total.exit(98);
            130
        }),
        8
    );
}
