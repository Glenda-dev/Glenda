//! Copy one already-checked fragment between a user frame and a service loan.
//! Freestanding AArch64 memcpy falls back to byte loads for a relative offset
//! of two or four bytes between buffers. Keep small transfers and tails
//! on that implementation and batch full words without touching FP state.

use core::{mem::MaybeUninit, slice};

/// # Safety
/// Both pointers must be aligned for T and refer to disjoint, readable and
/// writable ranges respectively, each valid for len bytes.
#[inline(always)]
unsafe fn batch<T: Copy>(src: *const u8, dst: *mut u8, len: usize) -> usize {
    let count = len / size_of::<[T; 8]>();
    // SAFETY: The two spans contain exactly count full aligned blocks and
    // an optional tail. MaybeUninit imposes no validity requirement on T.
    let input = unsafe { slice::from_raw_parts(src.cast::<[MaybeUninit<T>; 8]>(), count) };
    let output = unsafe { slice::from_raw_parts_mut(dst.cast::<[MaybeUninit<T>; 8]>(), count) };
    for (source, target) in input.iter().zip(output) {
        // A whole-array assignment lowers to a call to memcpy per block on
        // soft-float AArch64. A fixed trip count gives LLVM scalar word moves.
        for (from, to) in source.iter().zip(target) {
            *to = *from;
        }
    }
    count * size_of::<[T; 8]>()
}

// RV64 memcpy already merges misaligned inputs with native word loads.
const HALFWORDS: bool = cfg!(target_arch = "aarch64");

/// # Safety
/// The caller verified permissions and resolved any write fault. Both ranges
/// are disjoint normal memory, pinned and valid for copying len bytes. The
/// user side must lie within a single page with its checked supervisor alias.
#[inline]
pub(crate) unsafe fn fragment(src: *const u8, dst: *mut u8, len: usize) {
    // SAFETY: Both implementations have the same range and access contract.
    unsafe { copy::<HALFWORDS>(src, dst, len) }
}

/// # Safety
/// Same requirements as `fragment`. HALFWORDS selects the AArch64 path.
#[inline(never)]
unsafe fn copy<const USE_HALFWORDS: bool>(src: *const u8, dst: *mut u8, len: usize) {
    let mut done = 0;
    if len >= 128 {
        // SAFETY: Check both alignments before viewing either range as words.
        if src.cast::<u64>().is_aligned() && dst.cast::<u64>().is_aligned() {
            done = unsafe { batch::<u64>(src, dst, len) };
        } else if src.cast::<u32>().is_aligned() && dst.cast::<u32>().is_aligned() {
            done = unsafe { batch::<u32>(src, dst, len) };
        } else if USE_HALFWORDS
            && src.cast::<u16>().is_aligned()
            && dst.cast::<u16>().is_aligned()
            && (src.addr() ^ dst.addr()) & 7 != 0
        {
            // With matching offsets memcpy can align both pointers together.
            done = unsafe { batch::<u16>(src, dst, len) };
        }
    }
    if done < len {
        // SAFETY: Only the remaining suffix of the original ranges is used.
        unsafe {
            src.add(done)
                .copy_to_nonoverlapping(dst.add(done), len - done)
        };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn copy_matches_slice_with_mixed_alignment_and_guards() {
        const N: usize = 4096 + 32;
        let input: [u8; N] = core::array::from_fn(|i| (i * 73 + i / 251) as u8);
        let mut output = [0; N];
        let mut expected = [0; N];
        for src in 0..16 {
            for dst in 0..16 {
                for len in (0..=256).chain(4031..=4096) {
                    expected.fill(0xa5);
                    expected[dst..dst + len].copy_from_slice(&input[src..src + len]);
                    for (half, copy) in [
                        (super::HALFWORDS, super::fragment as unsafe fn(_, _, _)),
                        (!super::HALFWORDS, super::copy::<{ !super::HALFWORDS }>),
                    ] {
                        output.fill(0xa5);
                        // SAFETY: Independent arrays stand in for the pinned
                        // spans. Every range fits and includes a trailing guard.
                        unsafe { copy(input[src..].as_ptr(), output[dst..].as_mut_ptr(), len) };
                        assert_eq!(
                            output, expected,
                            "src={src} dst={dst} len={len} half={half}"
                        );
                    }
                }
            }
        }
    }
}
