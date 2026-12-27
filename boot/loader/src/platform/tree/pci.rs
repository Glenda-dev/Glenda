//! DT establishes host ownership. EFI reports the endpoints and assigned BARs.
use super::{
    ArrayVec, Device, FdtNode, IDS, Inventory, Isa, Path, Result, cells, range, translate,
};
use crate::acpi::Ecam;
use core::ops::Range;
use glenda_boot_options::hardware::PCI;

#[derive(Default)]
pub struct Hosts {
    ecam: ArrayVec<Ecam, 16>,
    regs: ArrayVec<Range<u64>, 16>,
    memory: ArrayVec<(usize, Range<u64>), 64>,
    implicit: bool,
}

impl Hosts {
    pub(super) fn add(
        &mut self,
        n: FdtNode<'_, '_>,
        path: &Path<'_, '_>,
        bits: u8,
        isa: Isa,
    ) -> Result<()> {
        let reg = range(n, path, bits)?;
        let unit = 1 << 20;
        if reg.pa % unit != 0 || reg.bytes % unit != 0 {
            return Err("unaligned PCI ECAM");
        }
        let (first, last) = match n.property("bus-range").map(|p| p.value) {
            Some(b) if b.len() == 8 => (cells(&b[..4])?, cells(&b[4..])?),
            None => (0, reg.bytes / unit - 1),
            _ => return Err("invalid PCI bus-range"),
        };
        if first > last || last > 255 || (last - first + 1) * unit > reg.bytes {
            return Err("PCI bus-range outside ECAM");
        }
        let domain = n.property("linux,pci-domain");
        if self.implicit || domain.is_none() && !self.ecam.is_empty() {
            return Err("ambiguous PCI domain");
        }
        self.implicit = domain.is_none();
        let segment = match domain {
            Some(p) if p.value.len() == 4 => {
                u16::try_from(cells(p.value)?).map_err(|_| "PCI domain overflow")?
            }
            None => 0,
            _ => return Err("invalid PCI domain"),
        };
        let host = self.ecam.len();
        let ecam = Ecam {
            base: reg
                .pa
                .checked_sub(first * unit)
                .ok_or("PCI ECAM base underflow")?,
            segment,
            first: first as u8,
            last: last as u8,
        };
        let extent = reg.pa..reg.pa + reg.bytes;
        if self
            .ecam
            .iter()
            .any(|e| e.segment == segment && e.first <= ecam.last && ecam.first <= e.last)
            || self
                .regs
                .iter()
                .any(|r| extent.start < r.end && r.start < extent.end)
        {
            return Err("overlapping PCI hosts");
        }
        self.ecam.try_push(ecam).map_err(|_| "too many PCI hosts")?;
        self.regs.push(extent);
        // Unsupported DMA paths cannot supply endpoints. A firmware-only ESP
        // on one of these buses does not prevent MMIO operation.
        let nodes = || path.iter().copied().chain(core::iter::once(n));
        if nodes().any(|x| {
            x.property("iommus").is_some()
                || x.property("iommu-map").is_some()
                || x.property("dma-ranges")
                    .is_some_and(|p| !p.value.is_empty())
        }) || isa == Isa::Arm64 && !nodes().any(|x| x.property("dma-coherent").is_some())
        {
            return Ok(());
        }
        let parent = path
            .last()
            .ok_or("missing PCI parent")?
            .cell_sizes()
            .address_cells;
        if n.cell_sizes().address_cells != 3
            || n.cell_sizes().size_cells != 2
            || !(1..=2).contains(&parent)
        {
            return Err("invalid PCI address cells");
        }
        let offset = 12 + 4 * parent;
        let raw = n.property("ranges").ok_or("missing PCI ranges")?.value;
        if raw.len() % (offset + 8) != 0 {
            return Err("truncated PCI ranges");
        }
        for row in raw.chunks_exact(offset + 8) {
            if row[0] & 3 < 2 {
                continue;
            }
            let len = cells(&row[offset..])?;
            let pa = translate(path, cells(&row[12..offset])?, len)?;
            cells(&row[4..12])?
                .checked_add(len)
                .ok_or("PCI range overflow")?;
            self.memory
                .try_push((host, pa..pa + len))
                .map_err(|_| "too many PCI ranges")?;
        }
        Ok(())
    }

    pub(in crate::platform) fn merge(
        &self,
        hw: &mut Inventory,
        allowed: u8,
        bits: u8,
        discover: impl FnOnce(&[Ecam]) -> Result<[Option<Device>; 3]>,
    ) -> Result<()> {
        if self.ecam.is_empty() {
            return Ok(());
        }
        for (i, item) in discover(&self.ecam)?.into_iter().enumerate() {
            let Some(d) = item else { continue };
            if allowed & (1 << i) == 0 || d.transport != PCI || d.id != IDS[i] {
                return Err("unauthorized PCI device");
            }
            if hw.devices[i].is_some() {
                return Err("ambiguous VirtIO MMIO and PCI device");
            }
            let host = self
                .ecam
                .iter()
                .position(|e| {
                    u32::from(e.segment) == d.bdf >> 16
                        && (e.first..=e.last).contains(&((d.bdf >> 8) as u8))
                })
                .ok_or("PCI device outside DT ECAM")?;
            for r in d.regions.iter().filter(|r| r.bytes != 0) {
                let end = r.pa.checked_add(r.bytes).ok_or("PCI region overflow")?;
                if end > 1u64 << bits
                    || self.regs.iter().any(|b| r.pa < b.end && b.start < end)
                    || self
                        .memory
                        .iter()
                        .filter(|(h, b)| *h == host && b.start <= r.pa && end <= b.end)
                        .count()
                        != 1
                {
                    return Err("PCI region outside usable DT ranges");
                }
            }
            hw.devices[i] = Some(d);
        }
        Ok(())
    }
}
