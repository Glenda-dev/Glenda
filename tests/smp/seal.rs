//! Compile with rustc --test tests/smp/seal.rs.
#[path = "../../kernel/arch/src/resident/parallel/seal.rs"]
mod seal;
use seal::{ALL_ROOTS, blocked, extend};

#[test]
fn repeat_collision_and_full_stop() {
    let a = 0x1000;
    let first = extend(0, a);
    let collide = (2..=256)
        .map(|x| x << 12)
        .find(|r| blocked(*r, first))
        .unwrap();
    let other = 0x2000;
    assert_eq!(first, extend(first, a));
    assert_eq!(first, extend(first, collide));
    assert!(!blocked(other, first));
    let two = extend(first, other);
    assert!(blocked(other, two) && blocked(a, two) && blocked(collide, two));
    assert!(!blocked(0x3000, two));
    for target in [0, ALL_ROOTS] {
        let full = extend(two, target);
        assert_eq!(full, ALL_ROOTS);
        assert_eq!(extend(full, a), full);
        assert!(!blocked(0, full));
        for page in 1..1024 {
            assert!(blocked(page << 12, full));
        }
    }
}

#[test]
fn publication_racing_admission() {
    // The optimistic first read can always be stale. Enumerate every
    // SeqCst order of announcement, recheck, publication and scan with
    // each participant's program order preserved. A conflicting reader
    // must retry admission or be observed by the editor before mutation.
    let root = 0x2000;
    for old in [0, extend(0, 0x1000)] {
        for target in [root, ALL_ROOTS, 0] {
            for order in [3u8, 5, 6, 9, 10, 12] {
                let mut seal = old;
                let mut reader = 0;
                let mut admitted = false;
                let mut seen = false;
                for step in 0..4 {
                    if order & (1 << step) != 0 {
                        if reader == 0 {
                            reader = root;
                        } else {
                            admitted = !blocked(root, seal);
                        }
                    } else if seal == old {
                        seal = extend(seal, target);
                    } else {
                        seen = blocked(reader, seal);
                    }
                }
                assert!(seen || !admitted);
            }
        }
    }
}
