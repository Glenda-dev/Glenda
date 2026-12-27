//! Facts discovered before leaving UEFI. Logical CPU 0 is the actual boot CPU.

use crate::{PAGE, Result};
use arrayvec::ArrayVec;
use fdt::{Fdt, node::FdtNode};
use glenda_boot_options::hardware::Inventory;
mod plic;
mod tree;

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
    pub hardware: Inventory,
    pub fw_cfg: Option<u64>,
    pub local_apic: Option<u64>,
}

/// Active translated GICv3 register banks. Only the frames needed for
/// enabled CPUs are retained across boot.
pub struct Gic {
    pub distributor: u64,
    pub redistributors: ArrayVec<(u64, u64), 2>,
}

impl Gic {
    fn bind(
        gic: FdtNode<'_, '_>,
        cpus: usize,
        mut bank: impl FnMut(usize) -> Result<glenda_boot_options::hardware::Region>,
    ) -> Result<Self> {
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
        let mut next = |index| {
            let r = bank(index)?;
            if !r.pa.is_multiple_of(PAGE) {
                return Err("invalid GIC register bank");
            }
            Ok((r.pa, r.bytes))
        };
        let (distributor, size) = next(0)?;
        if size < 64 << 10 {
            return Err("truncated GIC distributor");
        }
        let mut redistributors = ArrayVec::new();
        let mut remaining = (cpus * stride) as u64;
        for index in 1..=count {
            let (pa, bytes) = next(index)?;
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
        Ok(Self {
            distributor,
            redistributors,
        })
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
        allowed: u8,
        probe: impl FnMut(u64) -> Result<[u32; 3]>,
    ) -> Result<Self> {
        Self::discover_with_pci(
            isa,
            boot_id,
            dtb,
            counter_hz,
            pa_bits,
            nonce,
            allowed,
            probe,
            |_| Ok([None; 3]),
        )
    }

    pub fn discover_with_pci(
        isa: Isa,
        boot_id: u64,
        dtb: &[u8],
        counter_hz: u64,
        pa_bits: u8,
        nonce: u64,
        allowed: u8,
        probe: impl FnMut(u64) -> Result<[u32; 3]>,
        pci: impl FnOnce(
            &[crate::acpi::Ecam],
        ) -> Result<[Option<glenda_boot_options::hardware::Device>; 3]>,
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
        let tree = tree::Tree::discover(&fdt, isa, pa_bits, allowed, &cpus, probe)?;
        let (mut hardware, gic) = (tree.hardware, tree.gic);
        tree.pci.merge(&mut hardware, allowed, pa_bits, pci)?;
        let fw_cfg = tree.fw_cfg;
        Ok(Self {
            isa,
            cpus,
            clock_hz: hz,
            pa_bits,
            nonce,
            gic,
            hardware,
            fw_cfg,
            local_apic: None,
        })
    }
}

/// EFI_TIME stores UTC with a display offset. The offset is informational.
pub fn utc(
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    nanos: u32,
) -> Option<u64> {
    if !(1970..=2554).contains(&year)
        || !(1..=12).contains(&month)
        || hour > 23
        || minute > 59
        || second > 59
        || nanos >= 1_000_000_000
    {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let months = [
        31,
        28 + u8::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let i = usize::from(month - 1);
    if !(1..=months[i]).contains(&day) {
        return None;
    }
    let through = |y: u64| y * 365 + y / 4 - y / 100 + y / 400;
    let days = through(u64::from(year) - 1) - through(1969)
        + months[..i].iter().map(|v| u64::from(*v)).sum::<u64>()
        + u64::from(day - 1);
    let seconds = ((days * 24 + u64::from(hour)) * 60 + u64::from(minute)) * 60 + u64::from(second);
    seconds
        .checked_mul(1_000_000_000)?
        .checked_add(u64::from(nanos))
}
