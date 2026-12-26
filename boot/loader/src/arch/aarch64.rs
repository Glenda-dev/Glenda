use core::arch::{asm, naked_asm};
use glenda_loader::{Result, platform::Isa};
use r_efi::efi;

pub const ISA: Isa = Isa::Arm64;

pub fn cpu(_services: &efi::BootServices) -> Result<(u64, u64, u8)> {
    let (mpidr, hz, mmfr, el): (u64, u64, u64, u64);
    // SAFETY: AArch64 virt UEFI is a privileged EL1 or EL2 application.
    unsafe {
        asm!(
            "mrs {0}, mpidr_el1", "mrs {1}, cntfrq_el0",
            "mrs {2}, id_aa64mmfr0_el1", "mrs {3}, CurrentEL",
            out(reg) mpidr, out(reg) hz, out(reg) mmfr, out(reg) el,
            options(nostack, nomem),
        );
    }
    if !matches!(el, 4 | 8) || (mmfr >> 28) & 15 == 15 {
        return Err("requires EL1/EL2 and 4K page support");
    }
    // The initial format deliberately caps the usable range at 48 bits.
    let bits = *[32, 36, 40, 42, 44, 48, 48, 48]
        .get((mmfr & 15) as usize)
        .ok_or("invalid AArch64 physical width")?;
    Ok((mpidr & 0x00ff_00ff_ffff, hz, bits))
}

pub fn require_vhe() -> Result<()> {
    let (el,mmfr): (u64,u64);
    // SAFETY: Only the CurrentEL and architectural ID registers are read.
    unsafe {
        asm!("mrs {}, CurrentEL", "mrs {}, ID_AA64MMFR1_EL1",
             out(reg) el, out(reg) mmfr, options(nostack,nomem));
    }
    if el!=8 || (mmfr>>8)&15 != 1 {
        return Err("VM1 requires non-secure EL2 with VHE");
    }
    Ok(())
}

pub fn ticks() -> u64 {
    let value;
    // SAFETY: QEMU virt provides the physical counter to the kernel's EL.
    unsafe {
        asm!("mrs {}, cntpct_el0", out(reg) value, options(nostack, nomem));
    }
    value
}

pub fn sync(bytes: &[u8]) {
    let ctr: usize;
    // SAFETY: The entire region is identity mapped, page aligned, and owned
    // by the loader. Publish writes to the point of coherency before the switch.
    unsafe {
        asm!("mrs {}, ctr_el0", out(reg) ctr, options(nostack, nomem));
        let stride = 4 << ((ctr >> 16) & 15);
        for offset in (0..bytes.len()).step_by(stride) {
            asm!("dc cvac, {}", in(reg) bytes.as_ptr().add(offset), options(nostack));
        }
        asm!("dsb sy", "ic iallu", "dsb sy", "isb", options(nostack));
    }
}

// SAFETY: All inputs are passed in registers. The caller mapped this complete
// trampoline, including the fail-stop vector table, at its identity address.
// Stage 1 is switched with translation off to avoid live table regime changes.
#[unsafe(naked)]
pub unsafe extern "C" fn enter(
    _boot_va: u64,
    _size: u64,
    _magic: u64,
    _cpu: u64,
    _root: u64,
    _stack: u64,
    _entry: u64,
    _pa_bits: u64,
) -> ! {
    naked_asm!(
        "msr daifset, #0xf",
        "adr x8, 4f",
        "mrs x9, CurrentEL",
        "cmp x9, #8",
        "b.ne 2f",
        "msr vbar_el2, x8",
        "tbz x7, #63, 3f",
        // EL2 is retained only for explicitly selected VHE products. End
        // firmware translation before switching the EL2 register aliases.
        "mrs x10, sctlr_el2",
        "bic x10, x10, #1",
        "dsb sy",
        "msr sctlr_el2, x10",
        "isb",
        "mov x9, #(1 << 34)",
        "orr x9, x9, #(1 << 31)",
        "orr x9, x9, #(1 << 27)",
        "msr hcr_el2, x9",
        "isb",
        "msr cntvoff_el2, xzr",
        "mov x10, #(3 << 20)",
        "msr cpacr_el1, x10",
        "isb",
        "b 2f",
        "3:",
        "mov x9, #(1 << 31)", // HCR_EL2.RW
        "msr hcr_el2, x9",
        "mov x9, #3",
        "msr cnthctl_el2, x9",
        "msr cntvoff_el2, xzr",
        "mov x9, #0x33ff",
        "msr cptr_el2, x9",
        "mov x9, #0x3c5", // Masked EL1h
        "msr spsr_el2, x9",
        "adr x9, 2f",
        "msr elr_el2, x9",
        "msr vbar_el1, x8",
        "mrs x9, sctlr_el1",
        "bic x9, x9, #1",
        "msr sctlr_el1, x9",
        "isb",
        "eret",
        "2:",
        "msr spsel, #1",
        "msr vbar_el1, x8",
        "mrs x9, sctlr_el1",
        "bic x9, x9, #1",
        "dsb sy",
        "msr sctlr_el1, x9",
        "isb",
        "msr ttbr1_el1, x4",
        "add x10, x4, #4096",
        "msr ttbr0_el1, x10",
        "mov x10, #0x04ff",
        "msr mair_el1, x10",
        "mrs x10, id_aa64mmfr0_el1",
        "and x10, x10, #15",
        "mov x11, #5",
        "cmp x10, x11",
        "csel x10, x10, x11, ls",
        // T0SZ=T1SZ=16, both translation walks use 4K, WBWA, inner shareable.
        "mov x11, #0x3510",
        "movk x11, #0xb510, lsl #16",
        "orr x11, x11, x10, lsl #32",
        "msr tcr_el1, x11",
        "isb",
        "tlbi vmalle1",
        "dsb sy",
        "isb",
        "orr x9, x9, #1",
        "orr x9, x9, #4",
        "orr x9, x9, #0x1000",
        "msr sctlr_el1, x9",
        "isb",
        "mov sp, x5",
        "mov x30, xzr",
        "br x6",
        ".balign 2048",
        "4:",
        ".rept 16",
        "b .",
        ".balign 128",
        ".endr",
    );
}
