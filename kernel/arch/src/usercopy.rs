//! Copy a pinned fragment through supervisor aliases. A concurrent user
//! store must not race a Rust load, slice reference or compiler memcpy.
//! The volatile assembly blocks have memory clobbers, use integer registers
//! only and never read or write beyond either span. They do not promise an
//! atomic snapshot of a multiword user buffer.

use core::arch::asm;

// Keep the access width explicit on every ISA. The temporary must not share
// a register with the destination pointer, which is used after the load.
macro_rules! pair {
    ($src:ident, $dst:ident, $code:literal) => {
        // SAFETY: Both accesses fit the checked normal-memory spans and
        // meet this architecture's alignment requirements.
        unsafe {
            asm!($code, s = in(reg) $src, d = in(reg) $dst,
                 o = const OFFSET, t = out(reg) _, options(nostack, preserves_flags))
        }
    };
}

macro_rules! transfer {
    ($name:ident, $x86:literal, $arm:literal, $rv:literal, $la:literal) => {
        #[inline(always)]
        unsafe fn $name<const OFFSET: usize>(src: *const u8, dst: *mut u8) {
            #[cfg(target_arch = "x86_64")]
            pair!(src, dst, $x86);
            #[cfg(target_arch = "aarch64")]
            pair!(src, dst, $arm);
            #[cfg(target_arch = "riscv64")]
            pair!(src, dst, $rv);
            #[cfg(target_arch = "loongarch64")]
            pair!(src, dst, $la);
        }
    };
}
transfer!(
    u64_copy,
    "mov {t}, [{s} + {o}]; mov [{d} + {o}], {t}",
    "ldr {t}, [{s}, #{o}]; str {t}, [{d}, #{o}]",
    "ld {t}, {o}({s}); sd {t}, {o}({d})",
    "ld.d {t}, {s}, {o}; st.d {t}, {d}, {o}"
);
transfer!(
    u32_copy,
    "mov {t:e}, [{s} + {o}]; mov [{d} + {o}], {t:e}",
    "ldr {t:w}, [{s}, #{o}]; str {t:w}, [{d}, #{o}]",
    "lw {t}, {o}({s}); sw {t}, {o}({d})",
    "ld.w {t}, {s}, {o}; st.w {t}, {d}, {o}"
);
transfer!(
    half,
    "mov {t:x}, [{s} + {o}]; mov [{d} + {o}], {t:x}",
    "ldrh {t:w}, [{s}, #{o}]; strh {t:w}, [{d}, #{o}]",
    "lh {t}, {o}({s}); sh {t}, {o}({d})",
    "ld.h {t}, {s}, {o}; st.h {t}, {d}, {o}"
);
transfer!(
    byte,
    "mov {t:l}, [{s} + {o}]; mov [{d} + {o}], {t:l}",
    "ldrb {t:w}, [{s}, #{o}]; strb {t:w}, [{d}, #{o}]",
    "lb {t}, {o}({s}); sb {t}, {o}({d})",
    "ld.b {t}, {s}, {o}; st.b {t}, {d}, {o}"
);

/// # Safety
/// The caller checked permissions, resolved any write fault and pinned two
/// disjoint normal-memory spans for len bytes. User aliases cannot cross
/// the checked page. No Rust borrow may cover the concurrent user storage.
#[inline(never)]
pub(crate) unsafe fn fragment(src: *const u8, dst: *mut u8, len: usize) {
    let mut offset = 0;
    macro_rules! run {
        ($unit:ident,$n:literal) => {{
            // SAFETY: The prefix aligns both addresses. Each unrolled block
            // and each trailing access fits both pinned fragments.
            unsafe {
                while len - offset >= 8 * $n {
                    let from = src.add(offset);
                    let to = dst.add(offset);
                    $unit::<0>(from, to);
                    $unit::<$n>(from, to);
                    $unit::<{ 2 * $n }>(from, to);
                    $unit::<{ 3 * $n }>(from, to);
                    $unit::<{ 4 * $n }>(from, to);
                    $unit::<{ 5 * $n }>(from, to);
                    $unit::<{ 6 * $n }>(from, to);
                    $unit::<{ 7 * $n }>(from, to);
                    offset += 8 * $n;
                }
                while len - offset >= $n {
                    $unit::<0>(src.add(offset), dst.add(offset));
                    offset += $n;
                }
            }
        }};
    }
    // Peel the common prefix once. Some RV64 and LoongArch systems trap
    // on unaligned integer loads. An x86 integer mov can handle any offset.
    let different = src.addr() ^ dst.addr();
    let width = if cfg!(target_arch = "x86_64") {
        8
    } else {
        1usize << different.trailing_zeros().min(3)
    };
    if !cfg!(target_arch = "x86_64") {
        macro_rules! peel {
            ($unit:ident,$n:literal) => {
                if width > $n && len - offset >= $n && (src.addr() + offset) & $n != 0 {
                    // SAFETY: Smaller units already aligned both addresses.
                    unsafe {
                        $unit::<0>(src.add(offset), dst.add(offset));
                    }
                    offset += $n;
                }
            };
        }
        peel!(byte, 1);
        peel!(half, 2);
        peel!(u32_copy, 4);
    }
    if width == 8 {
        run!(u64_copy, 8);
    }
    if width >= 4 {
        run!(u32_copy, 4);
    }
    if width >= 2 {
        run!(half, 2);
    }
    run!(byte, 1);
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
                    output.fill(0xa5);
                    // SAFETY: Independent arrays model disjoint pinned spans.
                    unsafe {
                        super::fragment(input[src..].as_ptr(), output[dst..].as_mut_ptr(), len)
                    };
                    assert_eq!(output, expected, "src={src} dst={dst} len={len}");
                }
            }
        }
    }
}
