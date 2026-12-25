use crate::paging::BIG;

/// First address in each leaf table touched by a validated user range.
pub(super) fn leaf_starts(start: u64, end: u64) -> impl Iterator<Item = u64> {
    let first = start / BIG;
    let limit = if start < end {
        end.div_ceil(BIG)
    } else {
        first
    };
    (first..limit).map(move |region| start.max(region * BIG))
}
