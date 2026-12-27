//! Walk firmware buses in their own address spaces. An absent ranges property
//! and an empty ranges property have different meanings in the DT specification.
use super::{Gic, Isa, plic};
use crate::Result;
use arrayvec::ArrayVec;
use fdt::{Fdt, node::FdtNode};
use glenda_boot_options::hardware::{
    Console, Device, GOLDFISH, IDS, Inventory, MMIO, PL011, PL031, Region, UART_16550,
};

mod pci;

type Path<'b, 'a> = ArrayVec<FdtNode<'b, 'a>, 16>;

fn enabled(n: FdtNode<'_, '_>) -> bool {
    n.property("status")
        .is_none_or(|s| matches!(s.as_str(), Some("ok" | "okay")))
}
fn cells(data: &[u8]) -> Result<u64> {
    match data.len() {
        4 => Ok(u64::from(u32::from_be_bytes(data.try_into().unwrap()))),
        8 => Ok(u64::from_be_bytes(data.try_into().unwrap())),
        _ => Err("unsupported DT cell count"),
    }
}

fn translate(path: &Path<'_, '_>, mut pa: u64, bytes: u64) -> Result<u64> {
    if bytes == 0 || pa.checked_add(bytes).is_none() {
        return Err("invalid DT register range");
    }
    for buses in path.windows(2).rev() {
        let parent = buses[0].cell_sizes();
        let child = buses[1].cell_sizes();
        let data = buses[1]
            .property("ranges")
            .ok_or("untranslated DT bus")?
            .value;
        if data.is_empty() {
            continue;
        }
        let widths = [child.address_cells, parent.address_cells, child.size_cells];
        if widths.iter().any(|n| !(1..=2).contains(n)) {
            return Err("unsupported DT ranges");
        }
        let a = widths[0] * 4;
        let b = a + widths[1] * 4;
        let stride = b + widths[2] * 4;
        if data.len() % stride != 0 {
            return Err("truncated DT ranges");
        }
        let mut mapped = None;
        for row in data.chunks_exact(stride) {
            let base = cells(&row[..a])?;
            let target = cells(&row[a..b])?;
            let len = cells(&row[b..])?;
            let end = base.checked_add(len).ok_or("DT ranges overflow")?;
            if pa >= base && pa + bytes <= end {
                let out = target
                    .checked_add(pa - base)
                    .filter(|x| x.checked_add(bytes).is_some())
                    .ok_or("DT translation overflow")?;
                if mapped.replace(out).is_some() {
                    return Err("ambiguous DT ranges");
                }
            }
        }
        pa = mapped.ok_or("no containing DT range")?;
    }
    if pa == 0 {
        return Err("null DT register address");
    }
    Ok(pa)
}

fn range(n: FdtNode<'_, '_>, path: &Path<'_, '_>, bits: u8) -> Result<Region> {
    bank(n, path, bits, None)
}

// A bus translates all banks, including noncontiguous interrupt-controller
// ranges. Simple peripheral bindings still require exactly one range.
fn bank(n: FdtNode<'_, '_>, path: &Path<'_, '_>, bits: u8, index: Option<usize>) -> Result<Region> {
    let size = path.last().ok_or("no DT bus")?.cell_sizes();
    if !(1..=2).contains(&size.address_cells) || !(1..=2).contains(&size.size_cells) {
        return Err("unsupported DT cells");
    }
    let raw = n.property("reg").ok_or("missing DT device reg")?.value;
    let len = 4 * (size.address_cells + size.size_cells);
    if raw.len() % len != 0 || index.is_none() && raw.len() != len {
        return Err("invalid DT device range count");
    }
    let raw = raw
        .chunks_exact(len)
        .nth(index.unwrap_or(0))
        .ok_or("missing DT register bank")?;
    let (a, b) = raw.split_at(4 * size.address_cells);
    let bytes = cells(b)?;
    let pa = translate(path, cells(a)?, bytes)?;
    if pa + bytes > 1u64 << bits {
        return Err("DT device outside physical address width");
    }
    Ok(Region { pa, va: 0, bytes })
}

fn property(n: FdtNode<'_, '_>, name: &str, default: u8) -> Result<u8> {
    match n.property(name) {
        None => Ok(default),
        Some(p) => p
            .as_usize()
            .and_then(|v| u8::try_from(v).ok())
            .ok_or("invalid DT UART field"),
    }
}

fn irq(n: FdtNode<'_, '_>, isa: Isa) -> Result<u32> {
    let Some(v) = n.property("interrupts") else {
        return Ok(0);
    };
    let mut values = v
        .value
        .chunks_exact(4)
        .map(|r| u32::from_be_bytes(r.try_into().unwrap()));
    match (isa, v.value.len()) {
        (Isa::Riscv64, 4) => Ok(values.next().unwrap()),
        (Isa::Arm64, 12) if values.next() == Some(0) => {
            let spi = values.next().unwrap();
            if spi > 987 {
                return Err("DT SPI out of range");
            }
            Ok(if values.next() == Some(1) {
                spi + 32
            } else {
                0
            })
        }
        _ => Err("unsupported VirtIO IRQ specifier"),
    }
}

pub(super) struct Tree<'f, 'a> {
    source: &'f Fdt<'a>,
    cpus: &'f [u64],
    pub hardware: Inventory,
    pub pci: pci::Hosts,
    pub gic: Option<Gic>,
    controller: Option<u32>,
    pub fw_cfg: Option<u64>,
    chosen: Option<&'a str>,
    ranges: ArrayVec<(Region, u32, Option<u32>), 128>,
    isa: Isa,
    bits: u8,
}

impl<'f, 'a> Tree<'f, 'a> {
    pub fn discover(
        fdt: &'f Fdt<'a>,
        isa: Isa,
        bits: u8,
        allowed: u8,
        cpus: &'f [u64],
        mut probe: impl FnMut(u64) -> Result<[u32; 3]>,
    ) -> Result<Self> {
        let mut chosen = None;
        if let Some(p) = fdt.find_node("/chosen").and_then(|n| {
            n.property("stdout-path")
                .or_else(|| n.property("linux,stdout-path"))
        }) {
            let mut path = p
                .as_str()
                .ok_or("invalid DT stdout")?
                .split(':')
                .next()
                .unwrap();
            if !path.starts_with('/') {
                path = fdt
                    .find_node("/aliases")
                    .and_then(|n| n.property(path))
                    .and_then(|v| v.as_str())
                    .ok_or("missing DT stdout alias")?;
            }
            if !path.starts_with('/') {
                return Err("invalid DT stdout alias");
            }
            chosen = Some(fdt.find_node(path).ok_or("missing DT stdout device")?.name);
        }
        let mut tree = Self {
            source: fdt,
            cpus,
            gic: None,
            controller: None,
            hardware: Inventory::default(),
            pci: pci::Hosts::default(),
            fw_cfg: None,
            chosen,
            ranges: ArrayVec::new(),
            isa,
            bits,
        };
        let root = fdt.find_node("/").ok_or("missing DT root")?;
        if !enabled(root) {
            return Err("disabled DT root");
        }
        let mut path = ArrayVec::new();
        tree.visit(root, &mut path, allowed)?;
        tree.hardware.console.check()?;
        let mut claimed = [0u32; 32];
        for (_, irq, parent) in &tree.ranges {
            if *irq == 0 {
                continue;
            }
            if parent.is_none()
                || *parent != tree.controller
                || *irq >= 1024
                || tree.hardware.plic.is_some_and(|p| *irq > p.ndev)
            {
                return Err("invalid VirtIO interrupt route");
            }
            let word = &mut claimed[*irq as usize / 32];
            let bit = 1 << (*irq % 32);
            if *word & bit != 0 {
                return Err("shared VirtIO interrupt route");
            }
            *word |= bit;
        }
        for (reg, irq, _) in &tree.ranges {
            // Only the three read-only identification registers are sampled.
            // No status writes, queue claims or DMA setup occur during probing.
            let [magic, version, kind] = probe(reg.pa)?;
            if kind == 0 {
                continue;
            }
            let Some(slot) = IDS.iter().position(|id| u32::from(*id) == kind) else {
                continue;
            };
            if allowed & (1 << slot) == 0 {
                continue;
            }
            if magic != 0x74726976 || version != 2 {
                return Err("invalid modern VirtIO MMIO identity");
            }
            let mut d = Device {
                id: kind as u16,
                transport: MMIO,
                irq: *irq,
                ..Default::default()
            };
            d.regions[0] = *reg;
            if tree.hardware.devices[slot].replace(d).is_some() {
                return Err("ambiguous VirtIO MMIO device");
            }
        }
        Ok(tree)
    }

    fn phandle(&self, n: FdtNode<'_, '_>) -> Result<Option<u32>> {
        let Some(p) = n.property("phandle") else {
            return Ok(None);
        };
        let id = decode_handle(p.value)?;
        if self
            .source
            .all_nodes()
            .filter(|node| node.property("phandle").is_some_and(|v| v.value == p.value))
            .count()
            != 1
        {
            return Err("duplicate interrupt phandle");
        }
        Ok(Some(id))
    }

    fn visit<'b>(&mut self, n: FdtNode<'b, 'a>, path: &mut Path<'b, 'a>, allowed: u8) -> Result<()>
    where
        'a: 'b,
    {
        if !enabled(n) {
            return Ok(());
        }
        let compatible = |name: &str| n.compatible().is_some_and(|l| l.all().any(|s| s == name));
        let selected = self.chosen.is_none_or(|v| core::ptr::eq(n.name, v));
        if self.isa == Isa::Arm64 && compatible("arm,gic-v3") {
            if self.gic.is_some() {
                return Err("ambiguous GIC distributor");
            }
            if n.property("#interrupt-cells").and_then(|p| p.as_usize()) != Some(3) {
                return Err("unsupported GIC interrupt format");
            }
            self.controller = self.phandle(n)?;
            self.gic = Some(Gic::bind(n, self.cpus.len(), |i| {
                bank(n, path, self.bits, Some(i))
            })?);
        } else if self.isa == Isa::Riscv64
            && (compatible("riscv,plic0") || compatible("sifive,plic-1.0.0"))
        {
            if self.hardware.plic.is_some() {
                return Err("ambiguous PLIC controller");
            }
            self.controller = self.phandle(n)?;
            let (plic, contexts) = plic::bind(
                self.source,
                self.cpus,
                n,
                range(n, path, self.bits)?,
            )?;
            self.hardware.plic = Some(plic);
            self.hardware.contexts = contexts;
        } else if selected
            && (compatible("ns16550a") || compatible("ns16550") || compatible("arm,pl011"))
        {
            let reg = range(n, path, self.bits)?;
            let pl011 = compatible("arm,pl011");
            let width = property(n, "reg-io-width", if pl011 { 4 } else { 1 })?;
            let shift = property(n, "reg-shift", 0)?;
            let offset = n
                .property("reg-offset")
                .map(|p| cells(p.value))
                .transpose()?
                .unwrap_or(0);
            let c = Console {
                kind: if pl011 { PL011 } else { UART_16550 },
                width,
                shift,
                address: reg.pa.checked_add(offset).ok_or("DT UART offset")?,
            };
            c.check()?;
            if reg
                .bytes
                .checked_sub(offset)
                .is_none_or(|n| n < if pl011 { 0x48 } else { 8 << shift })
            {
                return Err("truncated DT UART");
            }
            if self.hardware.console.kind != 0 {
                return Err("ambiguous DT console");
            }
            self.hardware.console = c;
        } else if compatible("google,goldfish-rtc") || compatible("arm,pl031") {
            if self.hardware.rtc_kind != 0 {
                return Err("ambiguous DT RTC");
            }
            self.hardware.rtc = range(n, path, self.bits)?;
            self.hardware.rtc_kind = if compatible("arm,pl031") {
                PL031
            } else {
                GOLDFISH
            };
        } else if compatible("qemu,fw-cfg-mmio") {
            let reg = range(n, path, self.bits)?;
            if reg.bytes < 10 || reg.pa % 2 != 0 || self.fw_cfg.replace(reg.pa).is_some() {
                return Err("invalid DT fw_cfg");
            }
        } else if allowed != 0 && compatible("pci-host-ecam-generic") {
            self.pci.add(n, path, self.bits, self.isa)?;
        } else if allowed != 0 && compatible("virtio,mmio") {
            let nodes = || path.iter().copied().chain(core::iter::once(n));
            if nodes().any(|x| {
                x.property("iommus").is_some()
                    || x.property("iommu-map").is_some()
                    || x.property("dma-ranges")
                        .is_some_and(|p| !p.value.is_empty())
            }) {
                return Err("translated VirtIO MMIO needs DMA backend");
            }
            if self.isa == Isa::Arm64 && !nodes().any(|x| x.property("dma-coherent").is_some()) {
                return Err("noncoherent VirtIO MMIO unsupported");
            }
            let reg = range(n, path, self.bits)?;
            if reg.pa % 4 != 0
                || reg.bytes < 0x100
                || self
                    .ranges
                    .iter()
                    .any(|(s, _, _)| reg.pa < s.pa + s.bytes && s.pa < reg.pa + reg.bytes)
            {
                return Err("invalid VirtIO MMIO region");
            }
            if n.property("interrupts-extended").is_some() {
                return Err("unsupported VirtIO extended interrupt route");
            }
            let parent = nodes()
                .rev()
                .find_map(|a| a.property("interrupt-parent"))
                .map(|p| decode_handle(p.value))
                .transpose()?;
            self.ranges
                .try_push((reg, irq(n, self.isa)?, parent))
                .map_err(|_| "too many VirtIO MMIO devices")?;
        }
        path.try_push(n).map_err(|_| "DT bus nesting limit")?;
        for child in n.children() {
            self.visit(child, path, allowed)?;
        }
        path.pop();
        Ok(())
    }
}

fn decode_handle(bytes: &[u8]) -> Result<u32> {
    let id = u32::from_be_bytes(
        bytes
            .try_into()
            .map_err(|_| "bad interrupt phandle width")?,
    );
    if matches!(id, 0 | u32::MAX) {
        return Err("invalid interrupt phandle");
    }
    Ok(id)
}
