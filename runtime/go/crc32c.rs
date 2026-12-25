//! Freestanding ARMv8 CRC32C support for the ext4 and journal services.
//! Both helpers are local to the module. They do not touch SIMD state.
use core::arch::{
    aarch64::{__crc32cb, __crc32cd},
    asm,
};

#[unsafe(no_mangle)]
pub extern "C" fn glenda_crc32c_available() -> u64 {
    let features: u64;
    // SAFETY: The resident module runs at EL1 on the boot CPU. Read the
    // architectural feature field before entering any CRC-specific code.
    unsafe { asm!("mrs {}, id_aa64isar0_el1", out(reg) features, options(nostack, nomem)) };
    u64::from((features >> 16) & 15 == 1)
}

/// Extend a raw Castagnoli state without initial or final complement.
///
/// # Safety
/// The caller checked CRC32 support on this CPU and lends an initialized,
/// immutable subrange of the mounted volume for the duration of this call.
#[unsafe(no_mangle)]
#[target_feature(enable = "crc")]
pub unsafe extern "C" fn glenda_crc32c(mut state: u32, src: *const u8, len: usize) -> u32 {
    // SAFETY: The in-bounds, nonempty loan remains pinned during this call.
    let bytes = unsafe { core::slice::from_raw_parts(src, len) };
    // SAFETY: Every u64 bit pattern is valid. align_to confines the aligned
    // word reads to the input, including for unaligned directory records.
    let (prefix, words, tail) = unsafe { bytes.align_to::<u64>() };
    for &byte in prefix {
        state = __crc32cb(state, byte);
    }
    for &word in words {
        state = __crc32cd(state, word.to_le());
    }
    for &byte in tail {
        state = __crc32cb(state, byte);
    }
    state
}
