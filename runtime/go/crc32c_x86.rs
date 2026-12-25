//! AMD64 CRC32C for pinned ext4 and journal services. CPUID advertises
//! CRC32 with SSE4.2, but the instruction itself only uses integer registers.
use core::arch::{asm, x86_64::__cpuid};

use core::sync::atomic::{AtomicU8, Ordering};

// QEMU TCG advertises SSE4.2 but emulates CRC32 slowly. Use the
// existing table path under hypervisors other than identified KVM.
fn hardware_crc() -> bool {
    let flags = __cpuid(1).ecx;
    if flags & (1 << 20) == 0 {
        return false;
    }
    if flags & (1 << 31) == 0 {
        return true;
    }
    let id = __cpuid(0x4000_0000);
    id.ebx.to_le_bytes() == *b"KVMK"
        && id.ecx.to_le_bytes() == *b"VMKV"
        && id.edx.to_le_bytes() == *b"M\0\0\0"
}

#[unsafe(no_mangle)]
pub extern "C" fn glenda_crc32c_available() -> u64 {
    // A module stays on the resident CPU. Storage checks the superblock
    // repeatedly, so avoid serializing CPUID on every checkpoint.
    static MODE: AtomicU8 = AtomicU8::new(0);
    let mut mode = MODE.load(Ordering::Relaxed);
    if mode == 0 {
        mode = 1 + u8::from(hardware_crc());
        MODE.store(mode, Ordering::Relaxed);
    }
    u64::from(mode - 1)
}

/// Extend a raw Castagnoli state without complementing the input or output.
///
/// # Safety
/// The caller checked SSE4.2 on this CPU and lends a pinned initialized
/// range of len bytes. The range may be unaligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn glenda_crc32c(state: u32, src: *const u8, len: usize) -> u32 {
    let mut crc = u64::from(state);
    let mut i = 0;
    // SAFETY: CRC32 accepts unaligned operands. The two loops read only
    // complete words and then single bytes inside the checked loan.
    unsafe {
        while len - i >= 8 {
            asm!("crc32 {crc}, qword ptr [{p}]", crc = inout(reg) crc,
                p = in(reg) src.add(i), options(pure, readonly, nostack, preserves_flags));
            i += 8;
        }
        while i < len {
            asm!("crc32 {crc:e}, byte ptr [{p}]", crc = inout(reg) crc,
                p = in(reg) src.add(i), options(pure, readonly, nostack, preserves_flags));
            i += 1;
        }
    }
    crc as u32
}
