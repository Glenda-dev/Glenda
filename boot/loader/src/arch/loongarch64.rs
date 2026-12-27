//! LoongArch64 QEMU virt, PLV0, four levels of 4 KiB pages.
use core::arch::{asm, global_asm};
use glenda_loader::{Result, la_efi::efi, platform::Isa};

pub const ISA: Isa = Isa::Loongarch64;

fn config(index: u64) -> u64 {
    let data: u64;
    // SAFETY: CPUCFG is a read-only architectural query.
    unsafe {
        asm!("cpucfg {}, {}",out(reg)data,in(reg)index,options(nomem,nostack));
    }
    data & 0xffff_ffff
}

pub fn cpu(_: &efi::BootServices) -> Result<(u64, u64, u8)> {
    let id: u64;
    // SAFETY: UEFI executes at PLV0.
    unsafe {
        asm!("csrrd {}, 0x20",out(reg)id,options(nomem,nostack));
    }
    let ratio = config(5);
    let hz = (config(4) * (ratio & 0xffff))
        .checked_div(ratio >> 16)
        .ok_or("CPUCFG clock divisor")?;
    let geometry = config(1);
    if config(2) & 0x47 != 0x47 {
        return Err("requires FPU and LSX");
    }
    if (geometry >> 12) & 255 != 47 || geometry & (3 << 20) != 3 << 20 {
        return Err("requires 48-bit VA, NX and RPLV");
    }
    Ok((id & 0x7ff, hz, ((geometry >> 4) & 255) as u8 + 1))
}

pub fn ticks() -> u64 {
    let counter;
    // SAFETY: Read the constant frequency counter without changing TIMEID.
    unsafe {
        asm!("rdtime.d {}, $zero",out(reg)counter,options(nomem,nostack));
    }
    counter
}
pub fn sync(_: &[u8]) {
    // SAFETY: No other CPU accesses the loader's new code pages.
    unsafe {
        asm!("dbar 0", "ibar 0", options(nostack));
    }
}

unsafe extern "C" {
    pub fn enter(
        va: u64,
        size: u64,
        magic: u64,
        cpu: u64,
        root: u64,
        stack: u64,
        pc: u64,
        bits: u64,
    ) -> !;
}

// SAFETY: The transition occupies exactly two reserved identity pages. Run
// directly addressed while changing the two roots and refill vector. The
// physical refill handler runs in DA mode and saves its only scratch GPR.
global_asm!(r#"
.section .text.transition,"ax"
.balign 4096
.globl enter
.hidden enter
enter:
    li.w $t0, 8
    csrwr $t0, 0
    csrwr $zero, 0x4
    csrwr $zero, 0x41
    csrwr $zero, 0x180
    csrwr $zero, 0x181
    csrwr $zero, 0x182
    csrwr $zero, 0x183
    li.w $t0, 4096
    add.d $t0, $a4, $t0
    csrwr $t0, 0x19
    csrwr $a4, 0x1a
    li.w $t0, {pwcl}
    csrwr $t0, 0x1c
    li.w $t0, {pwch}
    csrwr $t0, 0x1d
    li.w $t0, 12
    csrwr $t0, 0x1e
    li.w $t0, 12
    csrwr $t0, 0x8e
    la.local $t0, .Lrefill
    csrwr $t0, 0x88
    csrwr $zero, 0x18
    invtlb 0, $zero, $zero
    dbar 0
    li.w $t0, 0xb0
    csrwr $t0, 0
    ibar 0
    move $sp, $a5
    move $ra, $zero
    jr $a6
.balign 4096
.Lrefill:
    csrwr $t0, 0x8b
    csrrd $t0, 0x1b
    lddir $t0, $t0, 3
    beqz $t0, .Lmissing
    lddir $t0, $t0, 2
    beqz $t0, .Lmissing
    lddir $t0, $t0, 1
    beqz $t0, .Lmissing
    ldpte $t0, 0
    ldpte $t0, 1
    b .Lfill
.Lmissing:
    csrwr $zero, 0x8c
    csrwr $zero, 0x8d
.Lfill:
    tlbfill
    csrrd $t0, 0x8b
    ertn
.balign 4096
"#, pwcl=const 12|(9<<5)|(21<<10)|(9<<15)|(30<<20)|(9<<25), pwch=const 39|(9<<6));
use glenda_loader::platform::Platform;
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
    let (devices, [block_msix, _, _], choice) =
        crate::uefi::pci::discover_pc(services, &tables, allowed, image, ISA, id)?;
    // Do not publish an orphaned PCH grant on a negotiated fallback.
    let pch = if choice.reason.is_some() && block_msix.is_none() {
        None
    } else {
        tables.pch
    };
    if block_msix.is_some() != pch.is_some() || block_msix.is_some_and(|x| x.bdf > 255) {
        return Err("LoongArch MSI-X domain");
    }
    let mut cpus = arrayvec::ArrayVec::new();
    cpus.push(id);
    // Only the tested QEMU virt firmware parks secondaries in the IOCSR
    // mailbox loop. Other firmware retains the existing BSP-only handoff.
    if tables.qemu && tables.ecam.iter().any(|w| w.segment == 0 && w.first == 0) {
        for &hwid in &tables.cpus {
            if hwid >= 2048 {
                return Err("invalid LoongArch CPUID");
            }
            if hwid != id {
                cpus.try_push(hwid).map_err(|_| "LoongArch CPU limit")?;
            }
        }
    }
    Ok((
        Platform {
            isa: ISA,
            cpus,
            clock_hz,
            pa_bits,
            nonce,
            gic: None,
            fw_cfg: tables.qemu.then_some(0x1e02_0000),
            hardware: glenda_boot_options::hardware::Inventory {
                console,
                sleep: tables.sleep,
                devices,
                block_msix,
                pch,
                ..Default::default()
            },
            local_apic: None,
        },
        rsdp,
        choice,
    ))
}
