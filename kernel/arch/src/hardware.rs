//! The loader discovers resources. The kernel independently intersects each
//! byte view with the actual, private device mappings retained across GBI1.
use crate::{paging::PAGE, platform::UART};
use glenda_boot_options::hardware::{Device, Inventory, MMIO as VIRTIO_MMIO, PORT_16550};
use glenda_core::boot::{BOOT_DATA, BootInfo, MAX_BYTES, MMIO, Memory};
use spin::Once;

#[cfg(any(target_arch = "x86_64", target_arch = "loongarch64"))]
#[path = "pci_msix.rs"]
pub(crate) mod msix;
type Result<T> = core::result::Result<T, &'static str>;
struct Hardware {
    inventory: Inventory,
    grants: [[u64; 16]; 3],
}
static HARDWARE: Once<Hardware> = Once::new();

pub fn initialize(boot: &BootInfo<'_>, base: u64, bytes: u64) -> Result<()> {
    const OFFSET: usize = MAX_BYTES - 2 * glenda_boot_options::PAGE;
    if bytes > OFFSET as u64
        || !boot.memory().any(|m| {
            m.kind == BOOT_DATA && m.flags & 7 == 1 && m.va == base && m.bytes >= MAX_BYTES as u64
        })
    {
        return Err("missing read-only device inventory");
    }
    // SAFETY: The read-only BootData region contains this complete page
    // outside the parsed GBI1 arrays. No references escape this function.
    let raw = unsafe {
        core::slice::from_raw_parts((base as *const u8).add(OFFSET), glenda_boot_options::PAGE)
    };
    let inv = Inventory::decode(boot.nonce(), raw)?;
    if inv.pch.is_some() && boot.machine() != 258
        || (inv.block_msix.is_some() && inv.pch.is_none() || inv.rng_msix.is_some() || inv.cmos)
            && boot.machine() != 62
    {
        return Err("wrong architecture for PC resources");
    }
    if let Some(pch) = inv.pch {
        // A PCH doorbell is never guest RAM or another retained device.
        if pch.address >= 1u64 << boot.pa_bits()
            || boot.memory().any(|r| {
                r.kind != glenda_core::boot::RESERVED
                    && r.pa <= pch.address
                    && pch.address < r.pa + r.bytes
            })
        {
            return Err("PCH MSI target overlaps boot grant");
        }
    }
    if inv.pm1a_port != 0 && boot.machine() != 62 || inv.sleep.bytes != 0 && boot.machine() != 258 {
        return Err("wrong architecture for ACPI sleep register");
    }
    let c = inv.console;
    if c.kind == PORT_16550 {
        if boot.machine() != 62 {
            return Err("port I/O unavailable");
        }
    } else if !boot.memory().any(|m| {
        m.kind == MMIO
            && m.va == UART
            && m.pa == c.address & !(PAGE - 1)
            && m.attr == 2
            && m.flags == 3
            && m.bytes == PAGE
    }) {
        return Err("console outside boot grant");
    }
    crate::serial::install(c)?;
    if inv
        .plic
        .is_some_and(|p| boot.machine() != 243 || p.hart != boot.boot_cpu())
    {
        return Err("wrong interrupt controller owner");
    }
    if inv.contexts.0[boot.cpu_count() as usize..]
        .iter()
        .any(|&v| v != 0)
    {
        return Err("context outside CPU topology");
    }
    for r in inv.regions().chain(inv.extra_context_pages()) {
        let flags = if r == inv.rtc { 1 } else { 3 };
        if !boot.memory().any(|m| {
            m.kind == MMIO
                && m.flags == flags
                && m.attr == 2
                && m.va <= r.va
                && r.va + r.bytes <= m.va + m.bytes
                && m.pa + (r.va - m.va) == r.pa
        }) {
            return Err("hardware outside boot grant");
        }
    }
    let mut grants = [[0u64; 16]; 3];
    for (i, device) in inv.devices.iter().enumerate() {
        if let Some(d) = device {
            if d.transport == VIRTIO_MMIO {
                let addr = d.regions[0].va as *const u32;
                // SAFETY: The preceding checks prove an aligned, readable
                // device view. Never advance status during identity checks.
                let found = unsafe {
                    [
                        addr.read_volatile(),
                        addr.add(1).read_volatile(),
                        addr.add(2).read_volatile(),
                    ]
                };
                if found != [0x74726976, 2, u32::from(d.id)] {
                    return Err("VirtIO identity changed");
                }
            }
            // Instance numbers are scoped by the boot nonce. They name the
            // accepted resource, never a raw address or PCI location.
            grants[i] = d.grant(1, i as u64 + 1)?;
        }
    }
    HARDWARE.call_once(|| Hardware {
        inventory: inv,
        grants,
    });
    Ok(())
}

// PGDH is common to all PLV3 tasks in a given host. Private temporary
// hosts do not inherit the GED page. Only register permanent roots after
// installing all the authorized MMIO mappings for that host.
#[cfg(target_arch = "loongarch64")]
static POWER_ROOTS: [core::sync::atomic::AtomicU64; 3] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 3];

#[cfg(target_arch = "loongarch64")]
pub fn register_power_root(root: u64) {
    use core::sync::atomic::Ordering;
    if root == 0 || inventory().sleep.bytes == 0 {
        return;
    }
    for slot in &POWER_ROOTS {
        match slot.compare_exchange(0, root, Ordering::Release, Ordering::Relaxed) {
            Ok(_) => return,
            Err(old) if old == root => return,
            _ => (),
        }
    }
    // No slot means no authorization for the new root.
}

// Shutdown may run on an error path before firmware validation completes.
#[cfg(any(target_arch = "loongarch64", target_arch = "x86_64"))]
pub fn power() -> Option<&'static Inventory> {
    #[cfg(target_arch = "loongarch64")]
    {
        let root = crate::machine::root();
        if root == 0
            || !POWER_ROOTS
                .iter()
                .any(|s| s.load(core::sync::atomic::Ordering::Acquire) == root)
        {
            return None;
        }
    }
    HARDWARE.get().map(|hw| &hw.inventory)
}

pub fn inventory() -> &'static Inventory {
    &HARDWARE.get().expect("hardware before discovery").inventory
}
pub fn console_page() -> u64 {
    inventory().console.address & !(PAGE - 1)
}
pub fn device(slot: usize) -> Option<&'static Device> {
    inventory().devices.get(slot)?.as_ref()
}
pub fn owns(d: &Device, m: Memory) -> bool {
    m.kind == MMIO
        && m.flags == 3
        && m.attr == 2
        && d.regions
            .iter()
            .any(|r| r.bytes != 0 && r.va >= m.va && r.va + r.bytes <= m.va + m.bytes)
}
/// Narrow the resident service root after boot IRQ ownership has ended.
/// Tables::temporary already retains the console. The entropy device, RTC,
/// GIC/PLIC control banks and MSI-X configuration are boot-only mappings.
pub fn resident_region(m: Memory, embedded: bool) -> bool {
    if m.kind != MMIO || m.va == 0 || m.va == UART {
        return false;
    }
    #[cfg(target_arch = "x86_64")]
    if m.va == crate::machine::APIC {
        return true;
    }
    #[cfg(target_arch = "loongarch64")]
    if inventory().sleep.bytes == 1 && m.va == (inventory().sleep.va & !(PAGE - 1)) {
        return true;
    }
    !embedded
        && inventory().devices[..2]
            .iter()
            .flatten()
            .any(|d| owns(d, m))
}

pub fn grant(slot: usize, generation: u64) -> [u64; 16] {
    let mut view = HARDWARE.get().expect("grant before discovery").grants[slot];
    view[1] = generation;
    view
}
pub fn block(queue: u64, control: u64, arg: u64, generation: u64) -> [u64; 19] {
    let mut call = [0; 19];
    call[..16].copy_from_slice(&grant(0, generation));
    call[16..].copy_from_slice(&[queue, control, arg]);
    call
}

pub fn report(boot: &BootInfo<'_>) {
    let hw = inventory();
    crate::platform::detail(format_args!(
        "GLENDA:POWER pm1a={:#x} sleep_pa={:#x} sleep_va={:#x}",
        hw.pm1a_port, hw.sleep.pa, hw.sleep.va
    ));
    let (kind, base) = (hw.console.kind, hw.console.address);
    let (chip, bus) = match kind {
        glenda_boot_options::hardware::PL011 => ("PL011", "MMIO"),
        PORT_16550 => ("NS16550A", "I/O port"),
        _ => ("NS16550A", "MMIO"),
    };
    crate::platform::status(
        "Console",
        format_args!(
            "{chip}  |  {bus} {base:#x}  |  {}-bit registers",
            hw.console.width * 8
        ),
    );
    if let Some((source, _, bytes)) = boot.platform() {
        let format = match source {
            1 => "ACPI RSDP",
            2 => "Device tree",
            _ => "Firmware",
        };
        let count = hw.devices.iter().flatten().count();
        crate::platform::status(
            "Firmware",
            format_args!("{format}  |  {bytes} bytes  |  {count} VirtIO device(s) selected"),
        );
    }
    if let Some(p) = hw.plic {
        crate::platform::debug(
            "IRQ",
            format_args!("PLIC  |  {} sources  |  supervisor hart {}", p.ndev, p.hart),
        );
    }
    crate::platform::detail(format_args!(
        "GLENDA:CONSOLE kind={kind} address={base:#x} width={} shift={}",
        hw.console.width, hw.console.shift
    ));
    for (slot, d) in hw.devices.iter().enumerate() {
        if let Some(d) = d {
            let r = d.regions[0];
            crate::platform::detail(format_args!(
                "GLENDA:RESOURCE instance={} virtio={} transport={} bdf={:#x} irq={} pa={:#x} bytes={} va={:#x}",
                slot + 1,
                d.id,
                d.transport,
                d.bdf,
                d.irq,
                r.pa,
                r.bytes,
                r.va
            ));
        }
    }
}

#[cfg(target_arch = "riscv64")]
pub(crate) fn controller_page(m: Memory) -> Result<bool> {
    use glenda_boot_options::hardware::{LIMIT, contexts::END};
    if m.va >= END || m.va.checked_add(m.bytes).is_some_and(|v| v <= LIMIT) {
        return Ok(false);
    }
    if m.kind != MMIO
        || m.flags != 3
        || m.attr != 2
        || m.bytes != PAGE
        || !inventory()
            .extra_context_pages()
            .any(|r| r.pa == m.pa && r.va == m.va)
    {
        return Err("overlap with private PLIC aperture");
    }
    Ok(true)
}
