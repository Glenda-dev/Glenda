#![no_std]
//! Freestanding compiler support for trusted allocation-free LLGo services.
//! Only known, statically resolved sites are linked. Unexpected runtime
//! imports fail at link time. The linker keeps all helpers module-local.
//! memcpy, memmove and memset come from Rust's target compiler_builtins.
//! This avoids recursive lowering to libc and byte-at-a-time fallbacks.

use core::arch::asm;

#[cfg(all(target_arch = "aarch64", glenda_crc32c))]
mod crc32c;
#[cfg(all(target_arch = "x86_64", glenda_crc32c))]
mod crc32c_x86;

type Invoke = extern "C" fn(u64, u64, u64, u64, u64, u64) -> u64;

/// The first argument is the read-only entry supplied by the host when the
/// service is entered. Authority is checked again on the privileged side.
#[unsafe(no_mangle)]
pub extern "C" fn glenda_gate(
    gateway: Invoke,
    h: u64,
    op: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
) -> u64 {
    gateway(h, op, a, b, c, d)
}

// Each of these calls in the NewGen IR terminates an exceptional block.
// A trusted module violating its own checked bounds must never continue.
#[unsafe(export_name = "runtime.checkNil")]
pub extern "C" fn nil(_: *const u8) -> ! {
    fault()
}

#[unsafe(export_name = "runtime.checkBounds")]
pub extern "C" fn bounds(_: usize, _: usize) -> ! {
    fault()
}

// NewGen lowers a failed full or partial slice range check to three
// machine words. Keep the same fail-stop policy as for array bounds.
#[unsafe(export_name = "runtime.checkSliceBounds")]
pub extern "C" fn slice_bounds(_: usize, _: usize, _: usize) -> ! {
    fault()
}

// NewGen checks unsafe.Slice length, pointer arithmetic and nonempty
// slices over nil. Both panic paths have the same no-argument ABI.
#[unsafe(export_name = "runtime.panicunsafeslicelen")]
pub extern "C" fn slice_length() -> ! {
    fault()
}

#[unsafe(export_name = "runtime.panicunsafeslicenilptr")]
pub extern "C" fn slice_nil() -> ! {
    fault()
}

#[cold]
fn fault() -> ! {
    // SAFETY: Raise a synchronous privileged exception. The resident
    // supervisor's fault vector is installed throughout the call.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        asm!("ud2", options(noreturn))
    }
    #[cfg(target_arch = "loongarch64")]
    unsafe { asm!("break 0", options(noreturn)) }
    #[cfg(target_arch = "riscv64")]
    unsafe {
        asm!("unimp", options(noreturn))
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!("brk #0x427", options(noreturn))
    }
}
