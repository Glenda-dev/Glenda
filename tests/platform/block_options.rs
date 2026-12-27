//! rustc --edition 2024 --test tests/platform/block_options.rs -o /tmp/block-options
#[path = "../../kernel/arch/src/resident/block_irq/selection.rs"]
mod selection;
use selection::{Mode, Selection};

#[test]
fn optional_and_explicit_modes() {
    assert_eq!(
        Selection::parse("glenda.blk.commit=off glenda.blk.irq=1 unrelated", false),
        Ok(None)
    );
    for (text, mode, remote) in [
        ("local", Mode::Local, false),
        ("auto", Mode::Auto, false),
        ("worker", Mode::Worker, true),
        ("async", Mode::Async, true),
    ] {
        let opts = format!("glenda.blk.runtime={text}");
        let s = Selection::parse(&opts, false).unwrap().unwrap();
        assert_eq!(s.mode, mode);
        assert_eq!(s.remote(), remote);
        assert_eq!(s.forward(), remote);
        assert!(!s.trace && !s.track_writes() && !s.refill);
        let with_cycle = Selection::parse(&format!("glenda.cpu.cycle=2 {opts}"), false);
        if mode == Mode::Async {
            assert!(with_cycle.is_err());
        } else {
            assert!(!with_cycle.unwrap().unwrap().forward());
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
                if let Ok(Some(s)) = parsed {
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
