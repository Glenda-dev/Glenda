use core::arch::{
    asm, naked_asm,
    x86_64::{__cpuid, _rdtsc},
};
use glenda_loader::{
    Result, amd64,
    platform::{Isa, Platform},
};
use r_efi::efi;

#[path = "processors.rs"]
mod processors;

pub const ISA: Isa = Isa::X86_64;

pub fn ticks() -> u64 {
    // SAFETY: TSC support is part of the AMD64 firmware contract.
    unsafe { _rdtsc() }
}

pub fn cpu(services: &efi::BootServices) -> Result<(u64, u64, u8)> {
    let (ext, width, features, bsp, cr4);
    // SAFETY: CPUID and CR4 are available to this 64-bit ring-0 UEFI application.
    unsafe {
        ext = __cpuid(0x80000000).eax;
        features = __cpuid(0x80000001).edx;
        width = __cpuid(0x80000008).eax as u8;
        bsp = if __cpuid(0).eax >= 11 && __cpuid(11).ebx != 0 {
            __cpuid(11).edx
        } else {
            __cpuid(1).ebx >> 24
        };
        asm!("mov {}, cr4",out(reg) cr4,options(nomem,nostack,preserves_flags));
    }
    let cr4: u64 = cr4;
    let needed = (1 << 29) | (1 << 20) | (1 << 11);
    if ext < 0x80000008
        || features & needed != needed
        || !(36..=52).contains(&width)
        || cr4 & (1 << 12) != 0
    {
        return Err("requires four-level long mode, NX and SYSCALL");
    }
    // CPUID.15H is not required on virtual CPUs. Calibrate against the UEFI
    // delay service, using the least delayed of three measurements.
    let mut elapsed = u64::MAX;
    for _ in 0..3 {
        let before = ticks();
        // SAFETY: Boot services are live until the final memory-map handoff.
        if unsafe { (services.stall)(10000) }.is_error() {
            return Err("TSC calibration failed");
        }
        elapsed = elapsed.min(ticks().wrapping_sub(before));
    }
    if !(10_000..=200_000_000).contains(&elapsed) {
        return Err("invalid TSC frequency");
    }
    Ok((u64::from(bsp), elapsed * 100, width.min(48)))
}

fn local_apic(pa_bits: u8) -> Result<Option<u64>> {
    // SAFETY: The BSP is in ring zero. Check the CPUID APIC feature before
    // accessing IA32_APIC_BASE. Leave the firmware-selected mode unchanged.
    unsafe {
        if __cpuid(1).edx & (1 << 9) == 0 {
            return Err("missing Local APIC");
        }
        let (lo, hi): (u32, u32);
        asm!("rdmsr", in("ecx") 0x1bu32, out("eax") lo, out("edx") hi, options(nomem,nostack));
        amd64::apic_window(u64::from(hi) << 32 | u64::from(lo), pa_bits)
    }
}

pub fn platform<'a>(
    services: &efi::BootServices,
    system: &'a efi::SystemTable,
    id: u64,
    clock_hz: u64,
    pa_bits: u8,
    nonce: u64,
    allowed: u8,
    image: efi::Handle,
) -> Result<(Platform, &'a [u8], crate::uefi::pci::BlockChoice)> {
    let (rsdp, tables) = crate::uefi::acpi::discover(services, system, ISA, pa_bits, allowed)?;
    if !tables.cpus.contains(&id) {
        return Err("boot CPU missing from MADT");
    }
    let console = tables.console;
    let (devices, [block_msix, _, rng_msix], choice) =
        crate::uefi::pci::discover_pc(services, &tables, allowed, image, ISA, id)?;
    if block_msix.is_some()
        && (!tables.qemu
            || tables.pm1a_port != glenda_boot_options::hardware::Q35_PM1A
            || devices[0].is_none_or(|d| d.bdf > 255))
    {
        return Err("unsupported block MSI-X topology");
    }
    let local_apic = local_apic(pa_bits)?;
    if local_apic.is_some() && local_apic != tables.local_apic {
        return Err("MADT local APIC disagrees with MSR");
    }
    Ok((
        Platform {
            isa: ISA,
            cpus: processors::enumerate(services, id, local_apic.is_none(), &tables.cpus)?,
            clock_hz,
            pa_bits,
            nonce,
            gic: None,
            fw_cfg: tables.qemu.then_some(0x510),
            hardware: glenda_boot_options::hardware::Inventory {
                console,
                pm1a_port: tables.pm1a_port,
                devices,
                block_msix,
                rng_msix,
                cmos: tables.qemu,
                ..Default::default()
            },
            local_apic,
        },
        rsdp,
        choice,
    ))
}

pub fn sync(_bytes: &[u8]) {
    // Normal write-back memory has coherent instruction and data caches.
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}

// SAFETY: The loader reserves an identity-mapped transition, kernel RX
// image, high stack and read-only GBI. No firmware memory is used after CR3.
#[unsafe(naked)]
pub unsafe extern "sysv64" fn enter(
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
        "cli",
        "cld",
        "mov r10, [rsp+8]",
        "mov r11, rcx",
        "mov r12, rdx",
        "mov ecx, 0xc0000080",
        "rdmsr",
        "or eax, 0x800",
        "wrmsr",
        "mov rax, cr0",
        "or rax, 0x10000",
        "mov cr0, rax",
        "mov rax, cr4",
        "and rax, -129",
        "mov cr4, rax",
        "mov rdx, r12",
        "mov rcx, r11",
        "mov cr3, r8",
        "mov rsp, r9",
        "xor ebp, ebp",
        "jmp r10",
    )
}
