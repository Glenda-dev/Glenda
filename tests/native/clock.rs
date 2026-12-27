// rustc --edition=2024 --test tests/native/clock.rs -o /tmp/native-clock
#[path = "../../kernel/arch/src/user/application/threads/parallel/clock.rs"]
mod clock;

#[test]
fn placement_is_independent_of_queue_and_excludes_managed_stops() {
    for policy in ["gate", "ack-only", "checked", "local"] {
        let queue = format!("glenda.native.queue={policy}");
        let request = format!("{queue} glenda.native.clock=local");
        for (go, standalone) in [(false, false), (true, true), (true, false)] {
            assert_eq!(clock::local(&queue, go, standalone), Ok(false));
            assert_eq!(
                clock::local("glenda.native.clock=gate", go, standalone),
                Ok(false)
            );
            assert_eq!(
                clock::local(&request, go, standalone),
                Ok(!go || standalone)
            );
        }
    }
    for arg in [
        "glenda.native.clock=",
        "glenda.native.clock=local glenda.native.clock=gate",
    ] {
        assert!(clock::local(arg, false, false).is_err());
    }
}

#[test]
fn local_and_gated_costs_stay_separate() {
    let mut costs = clock::Costs::ZERO;
    costs.returned(11, false);
    costs.returned(7, true);
    costs.gated(19, 29);
    assert_eq!(
        (costs.local + costs.gate, costs.local, costs.errors),
        (3, 2, 1)
    );
    assert_eq!((costs.ticks, costs.wait, costs.hold), (18, 19, 29));
}
