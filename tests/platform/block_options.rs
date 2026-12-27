//! rustc --edition 2024 --test tests/platform/block_options.rs -o /tmp/block-options
#[path = "../../kernel/arch/src/resident/block_irq/selection.rs"]
mod selection;
use selection::{Mode, Selection};

#[test]
fn optional_and_explicit_modes() {
    assert_eq!(
        Selection::parse("glenda.blk.commit=off glenda.blk.irq=1 unrelated", false),
        Selection::parse("glenda.blk.runtime=auto glenda.blk.commit=off", false)
    );
    for audit in [true, false] {
        for suffix in [
            "",
            "glenda.cpu.offline=0",
            "glenda.cpu.cycle=2",
            "glenda.blk.commit=off",
        ] {
            let implicit = Selection::parse(suffix, audit).unwrap();
            assert_eq!(
                implicit,
                Selection::parse(&format!("glenda.blk.runtime=auto {suffix}"), audit).unwrap()
            );
            assert_eq!(implicit.mode, Mode::Auto);
        }
    }
    for (text, mode, remote) in [
        ("local", Mode::Local, false),
        ("auto", Mode::Auto, false),
        ("worker", Mode::Worker, true),
        ("async", Mode::Async, true),
    ] {
        let opts = format!("glenda.blk.runtime={text}");
        let s = Selection::parse(&opts, false).unwrap();
        assert_eq!(s.mode, mode);
        assert_eq!(s.remote(), remote);
        assert_eq!(s.forward(), remote);
        assert!(!s.trace && !s.track_writes() && !s.refill);
        let with_cycle = Selection::parse(&format!("glenda.cpu.cycle=2 {opts}"), false);
        if mode == Mode::Async {
            assert!(with_cycle.is_err());
        } else {
            assert!(!with_cycle.unwrap().forward());
        }
    }
}

#[test]
fn duplicate_and_bare() {
    for (key, value) in [
        ("runtime", "async"),
        ("commit", "all"),
        ("refill", "1"),
        ("writeback", "1"),
        ("trace", "1"),
    ] {
        let mut base = String::new();
        for (k, v) in [("runtime", "async"), ("commit", "all")] {
            if k != key {
                base.push_str(&format!(" glenda.blk.{k}={v}"));
            }
        }
        let name = format!("glenda.blk.{key}");
        let valid = format!("{name}={value}");
        assert!(Selection::parse(&format!("{base} {valid}"), true).is_ok());
        for malformed in [
            name.clone(),
            format!("{name}="),
            format!("{name}=0"),
            format!("{name}=1=1"),
            format!("{valid} {valid}"),
            format!("{valid} {name}"),
            format!("{name} {valid}"),
        ] {
            let text = format!("{base} {malformed}");
            assert!(Selection::parse(&text, true).is_err(), "{text}");
        }
    }
    for bad in [
        "glenda.blk.runtime=local glenda.blk.runtime=worker",
        "glenda.blk.runtime=async glenda.blk.commit=off glenda.blk.commit=all",
    ] {
        assert!(Selection::parse(bad, true).is_err());
    }
}

#[test]
fn option_matrix_in_both_orders() {
    for runtime in ["", "auto", "local", "worker", "async"] {
        for commit in ["", "off", "1", "commit", "all"] {
            for bits in 0..16 {
                let (wb, refill, trace, audit) =
                    (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
                let mut words = vec![];
                for (k, v) in [
                    ("runtime", runtime),
                    ("commit", commit),
                    ("writeback", if wb { "1" } else { "" }),
                    ("refill", if refill { "1" } else { "" }),
                    ("trace", if trace { "1" } else { "" }),
                ] {
                    if !v.is_empty() {
                        words.push(format!("glenda.blk.{k}={v}"))
                    }
                }
                let writing = wb || matches!(commit, "1" | "commit" | "all");
                let allowed = (!writing || runtime == "async")
                    && (!trace || audit && writing)
                    && (!refill || commit == "all");
                let text = words.join(" ");
                let parsed = Selection::parse(&text, audit);
                words.reverse();
                assert_eq!(parsed, Selection::parse(&words.join(" "), audit));
                assert_eq!(parsed.is_ok(), allowed, "{text} audit={audit}");
                if let Ok(s) = parsed {
                    assert_eq!(
                        (s.track_writes(), s.writeback, s.refill, s.trace),
                        (writing, wb, refill, trace)
                    );
                    let phases: Vec<_> = (0..=64).filter(|p| s.may_write(*p)).collect();
                    assert_eq!(
                        phases,
                        match commit {
                            "all" => vec![2, 3, 5],
                            "1" | "commit" => vec![3],
                            _ => vec![],
                        }
                    );
                }
            }
        }
    }
}

#[test]
fn automatic_routes_respect_sparse_ids_lifecycle_and_cpu_zero_evacuation() {
    const LOCAL: [(usize, bool, bool); 3] =
        [(15, true, false), (0, true, false), (238, true, false)];
    const REMOTE: [(usize, bool, bool); 3] =
        [(0, true, false), (6, false, true), (233, false, true)];
    let pick = |text: &str, fabric, lanes: &[(usize, bool, bool)]| {
        Selection::parse(&format!("glenda.blk.runtime=auto {text}"), true)
            .unwrap()
            .negotiate(fabric, lanes.iter().copied())
    };
    for (opts, fabric, routes, count, mode) in [
        ("", false, &LOCAL[..], 3, Mode::Async),
        ("", true, &LOCAL[..], 3, Mode::Local),
        ("", false, &LOCAL[..1], 1, Mode::Local),
        ("glenda.cpu.cycle=0", false, &LOCAL[..], 3, Mode::Local),
        ("glenda.cpu.offline=0", false, &LOCAL[..], 2, Mode::Async),
        ("glenda.cpu.offline=0", false, &LOCAL[..2], 1, Mode::Local),
        ("", false, &REMOTE[..], 3, Mode::Async),
        ("glenda.cpu.offline=0", false, &REMOTE[..], 2, Mode::Poll),
        ("", true, &REMOTE[..], 3, Mode::Poll),
        ("glenda.cpu.cycle=0", false, &REMOTE[..], 3, Mode::Poll),
        (
            "",
            false,
            &[(1, true, false), (7, false, false)][..],
            2,
            Mode::Poll,
        ),
        (
            "",
            false,
            &[(7, false, true), (8, false, true)][..],
            2,
            Mode::Poll,
        ),
    ] {
        let (s, n) = pick(opts, fabric, routes);
        assert_eq!((s.mode, n), (mode, count));
        for enabled in [
            s.writeback,
            s.refill,
            s.track_writes(),
            s.may_write(2),
            s.may_write(3),
            s.may_write(5),
            s.remote(),
        ] {
            assert_eq!(enabled, mode == Mode::Async);
        }
        assert!(!s.trace && !s.may_write(4));
    }
    let (s, n) = pick("glenda.blk.commit=off", false, &LOCAL);
    assert_eq!((s.mode, n), (Mode::Async, 3));
    assert!(!s.writeback && !s.refill && !s.track_writes());
}

#[test]
fn only_automatic_selection_can_fall_back() {
    for (text, want) in [
        ("local", Mode::Local),
        ("poll", Mode::Poll),
        ("worker", Mode::Worker),
        ("async", Mode::Async),
    ] {
        let sel = Selection::parse(&format!("glenda.blk.runtime={text}"), true).unwrap();
        let (actual, _) = sel.negotiate(false, [(1, false, false), (4, false, false)].into_iter());
        assert_eq!(actual.mode, want);
        assert_eq!(actual, sel);
    }
    for name in ["commit=all", "writeback=1", "refill=1", "trace=1"] {
        assert!(
            Selection::parse(&format!("glenda.blk.runtime=poll glenda.blk.{name}"), true).is_err()
        );
    }
}
