use core::{
    arch::{
        asm, naked_asm,
        x86_64::{__cpuid, _rdtsc},
    },
    ptr, slice,
};
use glenda_loader::{
    Result, amd64,
    platform::{Isa, Platform},
};
use r_efi::{efi, protocols::pci_io as pci};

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

fn devices(services: &efi::BootServices) -> Result<[Option<u64>; 2]> {
    let mut result = [None; 2];
    let mut guid = pci::PROTOCOL_GUID;
    let mut count = 0;
    let mut list = ptr::null_mut();
    // SAFETY: The firmware owns the protocol handles. Each out pointer refers
    // to a local value of the size specified by EFI_PCI_IO_PROTOCOL.
    unsafe {
        if (services.locate_handle_buffer)(
            efi::BY_PROTOCOL,
            &mut guid,
            ptr::null_mut(),
            &mut count,
            &mut list,
        )
        .is_error()
            || list.is_null()
            || count > 4096
        {
            return Err("PCI discovery failed");
        }
        for &handle in slice::from_raw_parts(list, count) {
            let mut interface = ptr::null_mut();
            if (services.handle_protocol)(handle, &mut guid, &mut interface).is_error()
                || interface.is_null()
            {
                return Err("PCI protocol unavailable");
            }
            let io = interface.cast::<pci::Protocol>();
            let (mut seg, mut bus, mut dev, mut fun) = (0, 0, 0, 0);
            if ((*io).get_location)(io, &mut seg, &mut bus, &mut dev, &mut fun).is_error() {
                return Err("invalid PCI location");
            }
            if (seg, bus, fun) != (0, 0, 0) || !matches!(dev, 4 | 5) {
                continue;
            }
            let mut config = [0u8; 256];
            if ((*io).pci.read)(
                io,
                pci::WIDTH_UINT8,
                0,
                config.len(),
                config.as_mut_ptr().cast(),
            )
            .is_error()
            {
                return Err("PCI config read failed");
            }
            let expected = if dev == 4 { 0x1042 } else { 0x1041 };
            let base = amd64::bar4(&config, expected)?;
            if result[dev - 4].replace(base).is_some() {
                return Err("duplicate PCI slot");
            }
            // Decode memory, allow bus mastering and suppress legacy INTx.
            // Both drivers poll their private split queues.
            let mut command = u16::from_le_bytes([config[4], config[5]]) | 0x406;
            if ((*io).pci.write)(
                io,
                pci::WIDTH_UINT16,
                4,
                1,
                ptr::from_mut(&mut command).cast(),
            )
            .is_error()
            {
                return Err("PCI command rejected");
            }
        }
        (services.free_pool)(list.cast());
    }
    Ok(result)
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
) -> Result<(Platform, &'a [u8])> {
    if system.configuration_table.is_null() || system.number_of_table_entries > 65536 {
        return Err("no ACPI configuration tables");
    }
    // SAFETY: The firmware keeps the configuration array and its ACPI 2.0
    // descriptor live until ExitBootServices. Only the RSDP is copied.
    let rsdp = unsafe {
        let tables =
            slice::from_raw_parts(system.configuration_table, system.number_of_table_entries);
        let ptr = tables
            .iter()
            .find(|t| t.vendor_guid == efi::ACPI_20_TABLE_GUID)
            .ok_or("missing ACPI 2.0")?
            .vendor_table;
        if ptr.is_null() {
            return Err("null ACPI root");
        }
        slice::from_raw_parts(ptr.cast::<u8>(), 36)
    };
    amd64::check_rsdp(rsdp)?;
    let local_apic = local_apic(pa_bits)?;
    Ok((
        Platform {
            isa: ISA,
            cpus: processors::enumerate(services, id, local_apic.is_none())?,
            clock_hz,
            pa_bits,
            nonce,
            gic: None,
            diagnostic_mmio: None,
            resident_rtc: None,
            pci: devices(services)?,
            local_apic,
        },
        rsdp,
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
