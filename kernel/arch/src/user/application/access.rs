//! User addresses can be modified by a sibling even while the caller is
//! stopped. The service gate pins translations, never the bytes themselves.
//! Do not build Rust references into mutable user memory. Sample wait words
//! with a single aligned load before registering the wait under that gate.
use core::arch::asm;

pub(super) unsafe fn word(addr: u64) -> u32 {
    let value: u64;
    // SAFETY: Caller validated alignment and pinned four readable bytes.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        asm!("mov {0:e}, dword ptr [{1}]",out(reg)value,in(reg)addr,options(nostack,preserves_flags));
        #[cfg(target_arch = "aarch64")]
        asm!("ldar {0:w}, [{1}]",out(reg)value,in(reg)addr,options(nostack,preserves_flags));
        #[cfg(target_arch = "riscv64")]
        asm!("lwu {0}, 0({1})","fence r,rw",out(reg)value,in(reg)addr,options(nostack));
        #[cfg(target_arch = "loongarch64")]
        asm!("ld.wu {0}, {1}, 0", "dbar 0",out(reg)value,in(reg)addr,options(nostack));
    }
    value as u32
}

pub(super) unsafe fn transfer(src: u64, dst: u64, n: u64) {
    // Check both page boundaries even when only one side is a user alias.
    // The service gate pins every page until the final fragment returns.
    use crate::paging::PAGE;
    let mut offset = 0;
    while offset < n {
        let from = src + offset;
        let to = dst + offset;
        let chunk = (n - offset).min(PAGE - from % PAGE).min(PAGE - to % PAGE);
        // SAFETY: Checked disjoint normal spans. The fragment never crosses
        // a page. Concurrent changes can yield a torn byte string, so
        // consumers validate their private snapshot before acting on it.
        unsafe { crate::usercopy::fragment(from as *const u8, to as *mut u8, chunk as usize) }
        offset += chunk;
    }
}
