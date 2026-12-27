//! A policy turn has one writer and one atomic reader gate. A bit excludes
//! every root in its bucket. A collision conservatively stops extra readers,
//! never fewer. Additions only broaden the seal until the owner releases it.

pub(super) const ALL_ROOTS: u64 = u64::MAX;

fn bucket(root: u64) -> u64 {
    // Mix the table page number. Adjacent pages should not all collide.
    1 << ((root >> 12).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58)
}

pub(super) fn extend(old: u64, root: u64) -> u64 {
    match root {
        0 | ALL_ROOTS => ALL_ROOTS,
        _ => old | bucket(root),
    }
}

pub(super) fn blocked(reader: u64, seal: u64) -> bool {
    // Zero in a lane is an idle reader. Zero as an edit target above
    // instead requests the same full barrier as quiesce().
    reader != 0 && seal != 0 && bucket(reader) & seal != 0
}
