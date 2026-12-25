use core::arch::{asm, naked_asm};
use core::ptr;
use glenda_loader::{Result, platform::Isa};
use r_efi::efi;

pub const ISA: Isa = Isa::Riscv64;
pub const PA_BITS: u8 = 48;

#[repr(C)]
struct RiscvBoot {
    revision: u64,
    get_boot_hart_id: unsafe extern "efiapi" fn(*mut Self, *mut usize) -> efi::Status,
}

pub fn cpu(services: &efi::BootServices) -> Result<(u64, u64, u8)> {
    let mut guid = efi::Guid::from_fields(
        0xccd15fec,
        0x6f73,
        0x4eec,
        0x83,
        0x95,
        &[0x3e, 0x69, 0xe4, 0xb9, 0x40, 0xbf],
    );
    let mut protocol = ptr::null_mut();
    let mut id = 0;
    // SAFETY: The RISC-V boot GUID selects the two-field EFI interface above.
    // The application is single-threaded and still owns boot services.
    unsafe {
        let status = (services.locate_protocol)(&mut guid, ptr::null_mut(), &mut protocol);
        if status.is_error() || protocol.is_null() {
            return Err("missing RISC-V boot protocol");
        }
        let boot = protocol.cast::<RiscvBoot>();
        if ((*boot).get_boot_hart_id)(boot, &mut id).is_error() {
            return Err("cannot identify boot hart");
        }
    }
    Ok((id as u64, 0, PA_BITS))
}

pub fn ticks() -> u64 {
    let value;
    // SAFETY: OpenSBI enables S-mode access to the time counter on virt.
    unsafe {
        asm!("rdtime {}", out(reg) value, options(nostack, nomem));
    }
    value
}

pub fn sync(_bytes: &[u8]) {
    // SAFETY: The boot hart exclusively owns the freshly loaded pages.
    unsafe {
        asm!("fence rw, rw", "fence.i", options(nostack));
    }
}

// SAFETY: The caller checks all mappings. Both translations cover this code
// at its firmware identity address. No data is read after writing satp.
#[unsafe(naked)]
pub unsafe extern "C" fn enter(
    _boot_va: u64,
    _size: u64,
    _magic: u64,
    _hart: u64,
    _root: u64,
    _stack: u64,
    _entry: u64,
    _pa_bits: u64,
) -> ! {
    naked_asm!(
        ".option push",
        ".option norelax",
        ".option norvc",
        "csrci sstatus, 2",
        "csrw sie, zero",
        "lla t0, 2f",
        "csrw stvec, t0",
        "srli a4, a4, 12",
        "li t0, 8",
        "slli t0, t0, 60",
        "or a4, a4, t0",
        "sfence.vma",
        "csrw satp, a4",
        "sfence.vma",
        "fence.i",
        "mv sp, a5",
        "li ra, 0",
        "jr a6",
        ".balign 4",
        "2: j 2b",
        ".option pop",
    );
}
