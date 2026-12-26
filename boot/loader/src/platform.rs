//! Facts discovered before leaving UEFI. Logical CPU 0 is the actual boot CPU.

use crate::{PAGE, Result};
use arrayvec::ArrayVec;
use fdt::Fdt;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Isa {
    X86_64,
    Riscv64,
    Loongarch64,
    Arm64,
}

impl Isa {
    pub const fn machine(self) -> u16 {
        match self {
            Self::X86_64 => elf::abi::EM_X86_64,
            Self::Loongarch64 => elf::abi::EM_LOONGARCH,
            Self::Riscv64 => elf::abi::EM_RISCV,
            Self::Arm64 => elf::abi::EM_AARCH64,
        }
    }
    pub const fn uart(self) -> u64 {
        match self {
            Self::X86_64 => 0, // COM1 uses port I/O.
            Self::Loongarch64 => 0x1fe0_01e0,
            Self::Riscv64 => 0x1000_0000,
            Self::Arm64 => 0x0900_0000,
        }
    }
    pub const fn va_bits(self) -> u8 {
        match self {
            Self::Riscv64 => 39,
            Self::Loongarch64 | Self::Arm64 | Self::X86_64 => 48,
        }
    }
}

pub struct Platform {
    pub isa: Isa,
    pub cpus: ArrayVec<u64, 256>,
    pub clock_hz: u64,
    pub pa_bits: u8,
    pub nonce: u64,
    pub gic: Option<Gic>,
    pub diagnostic_mmio: Option<u64>,
    pub resident_rtc: Option<u64>,
    pub pci: [Option<u64>; 3],
    pub local_apic: Option<u64>,
}

// Only the QEMU virt boot fixture owns these slots. Do not infer a DMA
// policy from an arbitrary compatible device, or touch translated buses.
fn virtio_slot(fdt: &Fdt<'_>, isa: Isa, slot: u64) -> Option<u64> {
    let (machine, pa, span) = match isa {
        Isa::X86_64 | Isa::Loongarch64 => return None,
        Isa::Riscv64 => ("riscv-virtio", 0x1000_1000, 0x1000),
        Isa::Arm64 => ("linux,dummy-virt", 0x0a00_0000, 0x200),
    };
    let pa = pa + slot * span as u64;
    if !fdt
        .find_node("/")?
        .compatible()?
        .all()
        .any(|s| s == machine)
    {
        return None;
    }
    for node in fdt.all_nodes() {
        if node.property("iommu-map").is_some() || node.property("iommus").is_some() {
            return None;
        }
    }
    fdt.all_nodes().find_map(|n| {
        if !n.compatible()?.all().any(|s| s == "virtio,mmio")
            || n.property("status")
                .is_some_and(|s| s.as_str() != Some("okay"))
            || (isa == Isa::Arm64 && n.property("dma-coherent").is_none())
        {
            return None;
        }
        let r = n.reg()?.next()?;
        (r.starting_address as u64 == pa && r.size == Some(span)).then_some(pa)
    })
}

// The resident fixture uses slot one for networking and slot two for
// entropy. On Arm these share the kernel-private page of slot zero.
fn resident_rtc(fdt: &Fdt<'_>, isa: Isa) -> Option<u64> {
    virtio_slot(fdt, isa, 1)?;
    virtio_slot(fdt, isa, 2)?;
    let (name, pa) = match isa {
        Isa::X86_64 | Isa::Loongarch64 => return None,
        Isa::Riscv64 => ("google,goldfish-rtc", 0x0010_1000),
        Isa::Arm64 => ("arm,pl031", 0x0901_0000),
    };
    let node = fdt.find_compatible(&[name])?;
    // ArmVirt EDK2 reserves PL031 for EFI runtime services and marks it
    // disabled. On this QEMU fixture Glenda never calls runtime services
    // after ExitBootServices. Take just one read-only data-register sample
    // without binding an RTC driver or touching its interrupt state.
    if let Some(status) = node.property("status")
        && !matches!(status.as_str(), Some("okay" | "ok"))
        && !(isa == Isa::Arm64 && status.as_str() == Some("disabled"))
    {
        return None;
    }
    let reg = node.reg()?.next()?;
    (reg.starting_address as u64 == pa && reg.size == Some(PAGE as usize)).then_some(pa)
}

/// The virt machine places the distributor and the first redistributor bank
/// below 4 GiB. Large CPU configurations can also describe a second bank.
pub struct Gic {
    pub distributor: u64,
    pub redistributors: ArrayVec<(u64, u64), 2>,
}

impl Gic {
    fn discover(fdt: &Fdt<'_>, cpus: usize) -> Result<Option<Self>> {
        let Some(gic) = fdt.find_compatible(&["arm,gic-v3"]) else {
            return Ok(None);
        };
        if gic.property("interrupt-controller").is_none() {
            return Err("missing interrupt controller property");
        }
        let count = gic
            .property("#redistributor-regions")
            .map_or(Some(1), |p| p.as_usize())
            .ok_or("invalid GICR region count")?;
        let stride = gic
            .property("redistributor-stride")
            .map_or(Some(128 << 10), |p| p.as_usize())
            .ok_or("invalid GICR stride")?;
        if !(1..=2).contains(&count) || stride != 128 << 10 {
            return Err("unsupported GICR layout");
        }
        let mut windows = gic.reg().ok_or("missing GIC register ranges")?;
        let mut next = || {
            let r = windows.next().ok_or("missing GIC register bank")?;
            let pa = r.starting_address as u64;
            let bytes = r.size.ok_or("missing GIC register bank length")? as u64;
            if pa == 0 || !pa.is_multiple_of(PAGE) || pa.checked_add(bytes).is_none() {
                return Err("invalid GIC register bank");
            }
            Ok((pa, bytes))
        };
        let (distributor, size) = next()?;
        if size < 64 << 10 {
            return Err("truncated GIC distributor");
        }
        let mut redistributors = ArrayVec::new();
        let mut remaining = (cpus * stride) as u64;
        for _ in 0..count {
            let (pa, bytes) = next()?;
            let used = bytes.min(remaining);
            if !used.is_multiple_of(stride as u64) {
                return Err("truncated GIC redistributor");
            }
            if used != 0 {
                redistributors.push((pa, used));
                remaining -= used;
            }
        }
        if remaining != 0 {
            return Err("insufficient GIC redistributors");
        }
        Ok(Some(Self {
            distributor,
            redistributors,
        }))
    }
}

impl Platform {
    pub fn discover(
        isa: Isa,
        boot_id: u64,
        dtb: &[u8],
        counter_hz: u64,
        pa_bits: u8,
        nonce: u64,
    ) -> Result<Self> {
        let fdt = Fdt::new(dtb).map_err(|_| "invalid device tree")?;
        let nodes = fdt.find_node("/cpus").ok_or("missing CPU topology")?;
        let mut cpus = ArrayVec::new();
        for cpu in nodes.children() {
            if cpu.property("device_type").and_then(|p| p.as_str()) != Some("cpu") {
                continue;
            }
            if let Some(status) = cpu.property("status")
                && !matches!(status.as_str(), Some("okay" | "ok"))
            {
                continue;
            }
            let id = cpu
                .property("reg")
                .and_then(|p| p.as_usize())
                .ok_or("invalid CPU ID")? as u64;
            if cpus.contains(&id) {
                return Err("duplicate hardware ID");
            }
            cpus.try_push(id).map_err(|_| "too many CPUs")?;
        }
        let index = cpus
            .iter()
            .position(|&id| id == boot_id)
            .ok_or("boot CPU missing from DTB")?;
        cpus.swap(index, 0);
        let hz = match isa {
            Isa::Riscv64 => nodes
                .property("timebase-frequency")
                .and_then(|p| p.as_usize())
                .ok_or("missing timebase")? as u64,
            Isa::X86_64 => return Err("device tree unexpected on AMD64"),
            Isa::Loongarch64 | Isa::Arm64 => counter_hz,
        };
        if hz == 0 || nonce == 0 || !(32..=56).contains(&pa_bits) {
            return Err("invalid clock, nonce or physical width");
        }
        let gic = match isa {
            Isa::Arm64 => Gic::discover(&fdt, cpus.len())?,
            Isa::Loongarch64 | Isa::Riscv64 | Isa::X86_64 => None,
        };
        Ok(Self {
            isa,
            cpus,
            clock_hz: hz,
            pa_bits,
            nonce,
            gic,
            diagnostic_mmio: virtio_slot(&fdt, isa, 0),
            resident_rtc: resident_rtc(&fdt, isa),
            pci: [None; 3],
            local_apic: None,
        })
    }
}
