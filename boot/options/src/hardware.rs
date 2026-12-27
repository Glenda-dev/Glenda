//! Private, read-only firmware inventory in the penultimate BootData page.
//! GBI1 and the original ACPI RSDP or FDT are unchanged. These records name
//! only the resources retained by this boot. They confer no user authority.

use crate::PAGE;
pub mod contexts;

pub const MMIO: u8 = 1;
pub const PCI: u8 = 2;
pub const UART_16550: u8 = 1;
pub const PL011: u8 = 2;
pub const PORT_16550: u8 = 3;
pub const PL031: u8 = 1;
pub const GOLDFISH: u8 = 2;
pub const LS7A: u8 = 3;
// Only these two board profiles have fixed S5 encodings. These constants
// constrain the firmware-supplied register, never supply a missing grant.
pub const Q35_PM1A: u16 = 0x604;
pub const VIRT_SLEEP: u64 = 0x100e_001c;
pub const IDS: [u16; 3] = [2, 1, 4];
pub const APERTURE: u64 = 0xffff_ffff_e1d0_0000;
pub const LIMIT: u64 = APERTURE + (1 << 20);
const MAGIC: u64 = 0x1_31574847; // GHW1, layout 1
const GRANT: u64 = 0x31445647; // GVD1
type Result<T> = core::result::Result<T, &'static str>;

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Region {
    pub pa: u64,
    pub va: u64,
    pub bytes: u64,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: u16,
    pub transport: u8,
    pub bdf: u32,
    pub irq: u32,
    pub multiplier: u32,
    /// Common, notify, ISR and device capabilities for PCI. MMIO uses only 0.
    pub regions: [Region; 4],
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Console {
    pub kind: u8,
    pub width: u8,
    pub shift: u8,
    pub address: u64,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Plic {
    pub priority: Region,
    pub enable: Region,
    pub context: Region,
    pub ndev: u32,
    pub hart: u64,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Msix {
    pub config: Region,
    pub table: Region,
    pub pending: Region,
    pub bdf: u32,
    pub offset: u8,
    pub control: u16,
    pub table_word: u32,
    pub pending_word: u32,
}

/// One LoongArch MADT EIO PIC and its PCH MSI message range. This
/// address is a device message target, never a CPU mapping.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Pch {
    pub address: u64,
    pub first: u16,
    pub count: u16,
    pub cascade: u8,
}
impl Pch {
    pub fn check(self) -> Result<()> {
        if self.address == 0
            || self.address % 4096 != 0
            || self.address >= 1 << 48
            || self.first < 32
            || self.count == 0
            || u32::from(self.first) + u32::from(self.count) > 256
            || !(2..=5).contains(&self.cascade)
        {
            return Err("invalid PCH MSI topology");
        }
        Ok(())
    }
}
/// Source compatibility with the original RNG-only inventory.
pub type RngMsix = Msix;

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Inventory {
    pub pm1a_port: u16,
    pub sleep: Region,
    pub block_msix: Option<Msix>,
    pub pch: Option<Pch>,
    pub rng_msix: Option<RngMsix>,
    pub cmos: bool,
    pub epoch_ns: u64,
    pub plic: Option<Plic>,
    pub contexts: contexts::Contexts,
    pub console: Console,
    pub rtc_kind: u8,
    pub rtc: Region,
    pub devices: [Option<Device>; 3],
}

impl Region {
    pub fn pages(self) -> Result<(u64, u64)> {
        if self.pa == 0 || self.bytes == 0 {
            return Err("empty device region");
        }
        let start = self.pa & !(PAGE as u64 - 1);
        let end = self
            .pa
            .checked_add(self.bytes)
            .and_then(|v| v.checked_next_multiple_of(PAGE as u64))
            .ok_or("device range overflow")?;
        if end - start > LIMIT - APERTURE {
            return Err("device range too large");
        }
        Ok((start, end - start))
    }

    fn check(self, min: u64, align: u64) -> Result<()> {
        if min == 0 && self == Self::default() {
            return Ok(());
        }
        self.pages()?;
        if self.bytes < min
            || self.pa % align != 0
            || (self.pa ^ self.va) % PAGE as u64 != 0
            || self.va < APERTURE
            || self.va.checked_add(self.bytes).is_none_or(|v| v > LIMIT)
        {
            return Err("invalid device mapping");
        }
        Ok(())
    }
}

impl Device {
    pub fn check(&self) -> Result<()> {
        let config = match self.id {
            1 => 12,
            2 => 8,
            4 => 0,
            _ => return Err("unknown VirtIO device"),
        };
        match self.transport {
            MMIO if self.bdf == 0
                && self.multiplier == 0
                && self.regions[1..] == [Region::default(); 3] =>
            {
                self.regions[0].check(0x100 + config, 4)
            }
            PCI => {
                for (r, (len, align)) in
                    self.regions
                        .iter()
                        .zip([(56, 4), (2, 2), (1, 1), (config, 4)])
                {
                    r.check(len, align)?;
                }
                Ok(())
            }
            _ => Err("invalid VirtIO transport"),
        }
    }

    /// GVD1 is passed to an already selected trusted driver. No physical
    /// register address or DMA token is implicit in this view.
    pub fn grant(&self, generation: u64, instance: u64) -> Result<[u64; 16]> {
        self.check()?;
        if generation == 0 || instance == 0 {
            return Err("missing device identity");
        }
        let mut words = [0; 16];
        words[..6].copy_from_slice(&[
            GRANT,
            generation,
            u64::from(self.id),
            u64::from(self.transport),
            u64::from(self.irq),
            u64::from(self.multiplier),
        ]);
        for (r, row) in self.regions.iter().zip(words[6..14].chunks_exact_mut(2)) {
            row.copy_from_slice(&[r.va, r.bytes]);
        }
        words[14] = u64::from(self.bdf);
        words[15] = instance;
        Ok(words)
    }
}

impl Console {
    pub fn check(self) -> Result<()> {
        if self.address == 0 {
            return Err("missing diagnostic console");
        }
        let bytes = match (self.kind, self.width, self.shift) {
            (PORT_16550, 1, 0) if self.address <= 0xfff8 => return Ok(()),
            (UART_16550, 1, 0) => 8,
            (UART_16550, 4, 2) => 32,
            (PL011, 4, 0) => 0x48,
            _ => return Err("unsupported diagnostic console"),
        };
        if self.address % u64::from(self.width) != 0
            || self.address % PAGE as u64 + bytes > PAGE as u64
        {
            return Err("invalid diagnostic console range");
        }
        Ok(())
    }
}

// Private GHW1 tail, mutually exclusive with PLIC contexts. The original
// RNG record and zero tail remain byte-compatible without a block grant.
const PCH_MSIX: u64 = 0x1_584d5047; // GPMX, layout 1
const BLOCK_MSIX: u64 = 0x1_584d4247; // GBMX, layout 1
fn encode_msix(x: Msix, mut put: impl FnMut(u64)) {
    put(u64::from(x.bdf) | u64::from(x.offset) << 32 | u64::from(x.control) << 48);
    put(u64::from(x.table_word) | u64::from(x.pending_word) << 32);
    for r in [x.config, x.table, x.pending] {
        for v in [r.pa, r.va, r.bytes] {
            put(v)
        }
    }
}
fn decode_msix(mut get: impl FnMut() -> u64) -> Result<Msix> {
    let info = get();
    if (info >> 40) & 255 != 0 {
        return Err("reserved MSI-X bits");
    }
    let offsets = get();
    let mut view = || Region {
        pa: get(),
        va: get(),
        bytes: get(),
    };
    let x = Msix {
        bdf: info as u32,
        offset: (info >> 32) as u8,
        control: (info >> 48) as u16,
        table_word: offsets as u32,
        pending_word: (offsets >> 32) as u32,
        config: view(),
        table: view(),
        pending: view(),
    };
    Ok(x)
}
impl Inventory {
    /// MMIO sources may only be driven exclusively on a controller that
    /// covers their interrupt number. Sharing a page does not imply sharing
    /// an interrupt. Missing routes can be probed without touching hardware.
    pub fn block_line(&self, first: u32, last: u32) -> Option<Device> {
        self.devices[0].filter(|d| {
            d.id == IDS[0]
                && d.transport == MMIO
                && d.irq != 0
                && (first..=last).contains(&d.irq)
                && !self.devices[1..].iter().flatten().any(|v| v.irq == d.irq)
        })
    }

    pub fn regions(&self) -> impl Iterator<Item = Region> + '_ {
        core::iter::once(self.rtc)
            .chain(core::iter::once(self.sleep))
            .chain(
                self.plic
                    .iter()
                    .flat_map(|p| [p.priority, p.enable, p.context]),
            )
            .chain(
                self.rng_msix
                    .iter()
                    .chain(self.block_msix.iter())
                    .flat_map(|x| [x.config, x.table, x.pending]),
            )
            .chain(self.devices.iter().flatten().flat_map(|d| d.regions))
            .filter(|r| r.bytes != 0)
    }

    pub fn check(&self) -> Result<()> {
        self.console.check()?;
        if self.sleep != Region::default() {
            if self.pm1a_port != 0 || self.sleep.pa != VIRT_SLEEP || self.sleep.bytes != 1 {
                return Err("invalid GED sleep register");
            }
            self.sleep.check(1, 1)?;
            if self.regions().any(|r| {
                r != self.sleep && {
                    let page = self.sleep.pa & !(PAGE as u64 - 1);
                    r.pa < page + PAGE as u64 && page < r.pa.saturating_add(r.bytes)
                }
            }) {
                return Err("shared GED sleep page");
            }
        }
        if self.pm1a_port != 0
            && (self.pm1a_port != Q35_PM1A
                || self.console.kind == PORT_16550
                    && self.console.address <= u64::from(self.pm1a_port) + 1
                    && u64::from(self.pm1a_port) < self.console.address + 8)
        {
            return Err("invalid PM1a control port");
        }
        self.check_contexts()?;
        if let Some(pch) = self.pch {
            pch.check()?;
            if self.block_msix.is_none()
                || self.rng_msix.is_some()
                || self.cmos
                || self.pm1a_port != 0
            {
                return Err("unbound PCH MSI topology");
            }
            for r in self.regions() {
                let (pa, bytes) = r.pages()?;
                if pa <= pch.address && pch.address < pa + bytes {
                    return Err("overlapping PCH MSI target");
                }
            }
        }
        if let Some(p) = self.plic {
            if !(1..=1023).contains(&p.ndev)
                || p.priority.bytes != 4096
                || p.enable.bytes != 128
                || p.context.bytes != 8
            {
                return Err("invalid PLIC resources");
            }
            p.priority.check(4096, 4096)?;
            p.enable.check(128, 128)?;
            p.context.check(8, 4096)?;
        }
        for (slot, grant) in [(0, self.block_msix), (2, self.rng_msix)] {
            let Some(x) = grant else { continue };
            let n = u64::from(x.control & 0x7ff) + 1;
            if self.plic.is_some()
                || self.devices[slot].is_none_or(|d| d.bdf != x.bdf || d.transport != PCI)
                || !(64..=244).contains(&x.offset)
                || x.offset % 4 != 0
                || x.control & 0xb800 != 0
                || x.table_word & 7 >= 6
                || x.pending_word & 7 >= 6
                || x.config.bytes != 4096
                || x.table.bytes != 16 * n
                || x.pending.bytes != 8 * n.div_ceil(64)
            {
                return Err("invalid MSI-X metadata");
            }
            x.config.check(4096, 4096)?;
            x.table.check(16, 8)?;
            x.pending.check(8, 8)?;
            // Controller pages must never be covered by a driver grant.
            for r in [x.config, x.table, x.pending] {
                let (base, len) = r.pages()?;
                if slot == 0
                    && let Some(y) = self.rng_msix
                {
                    for other in [y.config, y.table, y.pending] {
                        let (pa, bytes) = other.pages()?;
                        if base < pa + bytes && pa < base + len {
                            return Err("shared MSI-X controller page");
                        }
                    }
                }
                for view in self
                    .devices
                    .iter()
                    .flatten()
                    .flat_map(|d| d.regions)
                    .filter(|v| v.bytes != 0)
                {
                    let (pa, bytes) = view.pages()?;
                    if base < pa + bytes && pa < base + len {
                        return Err("MSI-X page shared with device grant");
                    }
                }
            }
        }
        match self.rtc_kind {
            0 if self.rtc == Region::default() => (),
            PL031 => self.rtc.check(4, 4)?,
            GOLDFISH => self.rtc.check(8, 4)?,
            LS7A => self.rtc.check(0x134, 4)?,
            _ => return Err("bad RTC descriptor"),
        }
        for (slot, device) in self.devices.iter().enumerate() {
            if let Some(d) = device {
                if d.id != IDS[slot]
                    || d.transport == PCI
                        && self.devices[..slot]
                            .iter()
                            .flatten()
                            .any(|p| p.transport == PCI && p.bdf == d.bdf)
                {
                    return Err("duplicate or misplaced VirtIO identity");
                }
                d.check()?;
            }
        }
        for (i, r) in self.regions().enumerate() {
            for s in self.regions().take(i) {
                if r.pa < s.pa + s.bytes && s.pa < r.pa + r.bytes
                    || r.va < s.va + s.bytes && s.va < r.va + r.bytes
                {
                    return Err("overlapping device capabilities");
                }
            }
        }
        Ok(())
    }

    /// Bind the inventory to one boot. The trailer is never counted towards
    /// the canonical GBI1 length, so it cannot be an embedded table.
    pub fn encode(&self, nonce: u64, page: &mut [u8]) -> Result<()> {
        if nonce == 0 || page.len() != PAGE {
            return Err("invalid GHW1 binding");
        }
        self.check()?;
        page.fill(0);
        let mut words = page.chunks_exact_mut(8);
        let mut put = |v: u64| words.next().unwrap().copy_from_slice(&v.to_le_bytes());
        put(MAGIC);
        put(nonce);
        put(u64::from(self.console.kind)
            | u64::from(self.console.width) << 8
            | u64::from(self.console.shift) << 16
            | u64::from(self.rtc_kind) << 24);
        put(self.console.address);
        for v in [self.rtc.pa, self.rtc.va, self.rtc.bytes] {
            put(v);
        }
        put(self.epoch_ns);
        let p = self.plic.unwrap_or_default();
        put(u64::from(p.ndev));
        put(p.hart);
        for r in [p.priority, p.enable, p.context] {
            for v in [r.pa, r.va, r.bytes] {
                put(v);
            }
        }
        for device in self.devices {
            let d = device.unwrap_or_default();
            put(u64::from(d.id) | u64::from(d.transport) << 16 | u64::from(d.bdf) << 32);
            put(u64::from(d.irq) | u64::from(d.multiplier) << 32);
            for r in d.regions {
                for v in [r.pa, r.va, r.bytes] {
                    put(v);
                }
            }
        }
        put(self.cmos as u64);
        let x = self.rng_msix.unwrap_or_default();
        encode_msix(x, &mut put);
        put(u64::from(self.pm1a_port));
        for v in [self.sleep.pa, self.sleep.va, self.sleep.bytes] {
            put(v);
        }
        if let Some(x) = self.block_msix {
            if let Some(p) = self.pch {
                put(PCH_MSIX);
                put(p.address);
                put(u64::from(p.first) | (u64::from(p.count) << 16) | (u64::from(p.cascade) << 32));
            } else {
                put(BLOCK_MSIX);
            }
            encode_msix(x, &mut put);
        } else if self.contexts.0[0] != 0 {
            put(contexts::VERSION);
            for group in self.contexts.0.chunks_exact(4) {
                put(group.iter().rev().fold(0, |v, &x| v << 16 | u64::from(x)));
            }
        }
        Ok(())
    }

    pub fn decode(nonce: u64, page: &[u8]) -> Result<Self> {
        if nonce == 0 || page.len() != PAGE {
            return Err("invalid GHW1 binding");
        }
        let mut words = page.chunks_exact(8);
        let mut get = || u64::from_le_bytes(words.next().unwrap().try_into().unwrap());
        if get() != MAGIC || get() != nonce {
            return Err("stale hardware inventory");
        }
        let flags = get();
        if flags >> 32 != 0 {
            return Err("GHW1 reserved flags");
        }
        let mut inv = Self {
            console: Console {
                kind: flags as u8,
                width: (flags >> 8) as u8,
                shift: (flags >> 16) as u8,
                address: get(),
            },
            rtc_kind: (flags >> 24) as u8,
            rtc: Region {
                pa: get(),
                va: get(),
                bytes: get(),
            },
            ..Self::default()
        };
        inv.epoch_ns = get();
        let ndev = u32::try_from(get()).map_err(|_| "invalid PLIC source limit")?;
        let hart = get();
        let mut region = || Region {
            pa: get(),
            va: get(),
            bytes: get(),
        };
        let p = Plic {
            priority: region(),
            enable: region(),
            context: region(),
            ndev,
            hart,
        };
        if p != Plic::default() {
            inv.plic = Some(p);
        }
        for slot in &mut inv.devices {
            let id = get();
            let irq = get();
            if id & 0xff00_0000 != 0 {
                return Err("GHW1 device flags");
            }
            let mut dev = Device {
                id: id as u16,
                transport: (id >> 16) as u8,
                bdf: (id >> 32) as u32,
                irq: irq as u32,
                multiplier: (irq >> 32) as u32,
                ..Device::default()
            };
            for r in &mut dev.regions {
                *r = Region {
                    pa: get(),
                    va: get(),
                    bytes: get(),
                };
            }
            if dev != Device::default() {
                *slot = Some(dev);
            }
        }
        inv.cmos = match get() {
            0 => false,
            1 => true,
            _ => return Err("invalid CMOS flag"),
        };
        let x = decode_msix(&mut get)?;
        if x != RngMsix::default() {
            inv.rng_msix = Some(x)
        }
        inv.pm1a_port = u16::try_from(get()).map_err(|_| "PM1a port overflow")?;
        inv.sleep = Region {
            pa: get(),
            va: get(),
            bytes: get(),
        };
        match get() {
            // Old loader. Only the verified bootstrap view is available.
            0 => (),
            PCH_MSIX => {
                let address = get();
                let x = get();
                if x >> 40 != 0 {
                    return Err("PCH reserved flags");
                }
                inv.pch = Some(Pch {
                    address,
                    first: x as u16,
                    count: (x >> 16) as u16,
                    cascade: (x >> 32) as u8,
                });
                inv.block_msix = Some(decode_msix(&mut get)?);
            }
            BLOCK_MSIX => inv.block_msix = Some(decode_msix(&mut get)?),
            contexts::VERSION => {
                for group in inv.contexts.0.chunks_exact_mut(4) {
                    let v = get();
                    for (i, id) in group.iter_mut().enumerate() {
                        *id = (v >> (i * 16)) as u16;
                    }
                }
                if inv.contexts.0[0] == 0 {
                    return Err("empty PLIC context extension");
                }
            }
            _ => return Err("unsupported GHW1 extension"),
        }
        if words.any(|v| v != [0; 8]) {
            return Err("GHW1 reserved tail");
        }
        inv.check()?;
        Ok(inv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Inventory {
        let mut inv = Inventory {
            console: Console {
                kind: UART_16550,
                width: 1,
                shift: 0,
                address: 0x9000,
            },
            ..Inventory::default()
        };
        for (i, pa) in [0x8210_0400, 0x8210_0a00].into_iter().enumerate() {
            let mut d = Device {
                id: IDS[i],
                transport: MMIO,
                ..Device::default()
            };
            d.regions[0] = Region {
                pa,
                va: APERTURE + (pa & 4095),
                bytes: 512,
            };
            inv.devices[i] = Some(d);
        }
        inv
    }
    #[test]
    fn block_line_requires_an_exclusive_mmio_source() {
        let mut inv = fixture();
        assert!(inv.block_line(0, 1023).is_none());
        for irq in [1, 31, 32, 1019, 1020, u32::MAX] {
            inv.devices[0].as_mut().unwrap().irq = irq;
            assert_eq!(
                inv.block_line(32, 1019).is_some(),
                (32..=1019).contains(&irq)
            );
            assert_eq!(inv.block_line(1, 31).is_some(), irq <= 31);
        }
        inv.devices[0].as_mut().unwrap().irq = 9;
        inv.devices[1].as_mut().unwrap().irq = 9;
        assert!(inv.block_line(1, 10).is_none());
        inv.devices[1] = None;
        assert_eq!(inv.block_line(9, 9), inv.devices[0]);
        inv.devices[0].as_mut().unwrap().transport = PCI;
        assert!(inv.block_line(1, 10).is_none());
        inv.devices[0] = None;
        assert!(inv.block_line(1, 10).is_none());
    }

    #[test]
    fn separate_views_on_one_aperture() {
        let inv = fixture();
        let mut page = [0; PAGE];
        inv.encode(3, &mut page).unwrap();
        assert_eq!(Inventory::decode(3, &page), Ok(inv));
        assert!(Inventory::decode(4, &page).is_err());
        assert!(Inventory::decode(3, &page[..PAGE - 1]).is_err());
        let g = inv.devices[0].unwrap().grant(7, 42).unwrap();
        assert_eq!(&g[..8], &[GRANT, 7, 2, 1, 0, 0, APERTURE + 0x400, 512]);
        assert_eq!(g[15], 42);
        page[PAGE - 1] = 1;
        assert!(Inventory::decode(3, &page).is_err());
    }
    #[test]
    fn msix_metadata_is_private_to_the_controller() {
        let mut inv = fixture();
        let r = |offset, bytes| Region {
            pa: 0x90000000 + offset,
            va: APERTURE + offset,
            bytes,
        };
        let mut dev = Device {
            id: 4,
            transport: PCI,
            bdf: 0x20,
            multiplier: 4,
            ..Default::default()
        };
        dev.regions = [
            r(0x1000, 64),
            r(0x2000, 16),
            r(0x3000, 1),
            Region::default(),
        ];
        inv.devices[2] = Some(dev);
        inv.cmos = true;
        let x = Msix {
            bdf: dev.bdf,
            config: r(0x4000, 4096),
            table: r(0x5000, 32),
            pending: r(0x5800, 8),
            offset: 0x80,
            control: 1,
            table_word: 1,
            pending_word: 0x801,
        };
        inv.rng_msix = Some(x);
        let mut page = [0; PAGE];
        inv.encode(1, &mut page).unwrap();
        assert_eq!(Inventory::decode(1, &page), Ok(inv));
        let grant = dev.grant(1, 3).unwrap();
        for r in [x.table, x.pending, x.config] {
            assert!(!grant.contains(&r.va))
        }
        for bad in [
            RngMsix { bdf: 1, ..x },
            RngMsix {
                table: r(0x1800, 32),
                ..x
            },
            RngMsix {
                control: 0x8001,
                ..x
            },
            RngMsix { offset: 0xff, ..x },
        ] {
            inv.rng_msix = Some(bad);
            assert!(inv.check().is_err())
        }
    }

    #[test]
    fn simultaneous_msix_is_bound_to_each_function() {
        let mut inv = fixture();
        let r = |offset, bytes| Region {
            pa: 0x90000000 + offset,
            va: APERTURE + offset,
            bytes,
        };
        for (slot, bdf, base) in [(0, 0x20, 0x1000), (2, 0x30, 0x9000)] {
            let dev = Device {
                id: IDS[slot],
                transport: PCI,
                bdf,
                multiplier: 4,
                regions: [
                    r(base, 64),
                    r(base + 4096, 16),
                    r(base + 8192, 1),
                    if slot == 0 {
                        r(base + 12288, 8)
                    } else {
                        Region::default()
                    },
                ],
                ..Default::default()
            };
            inv.devices[slot] = Some(dev);
            let x = Msix {
                bdf,
                config: r(base + 16384, 4096),
                table: r(base + 20480, 32),
                pending: r(base + 22528, 8),
                offset: 0x80,
                control: 1,
                table_word: 1,
                pending_word: 0x801,
            };
            if slot == 0 {
                inv.block_msix = Some(x)
            } else {
                inv.rng_msix = Some(x)
            }
        }
        let mut page = [0; PAGE];
        inv.encode(7, &mut page).unwrap();
        assert_eq!(Inventory::decode(7, &page), Ok(inv));
        assert!(Inventory::decode(8, &page).is_err());
        let x = inv.block_msix.unwrap();
        for bad in [
            Msix { bdf: 0x30, ..x },
            Msix {
                table: r(0xe400, 32),
                ..x
            },
            Msix {
                pending: r(0x1080, 8),
                ..x
            },
        ] {
            inv.block_msix = Some(bad);
            assert!(inv.check().is_err());
        }
        inv.block_msix = Some(x);
        inv.rng_msix = None;
        inv.pch = Some(Pch {
            address: 0x40000000,
            first: 96,
            count: 16,
            cascade: 4,
        });
        inv.encode(7, &mut page).unwrap();
        assert_eq!(Inventory::decode(7, &page), Ok(inv));
        inv.pch.as_mut().unwrap().address = x.config.pa;
        assert!(inv.check().is_err());
        inv.pch = None;
        inv.encode(7, &mut page).unwrap();
        assert_eq!(Inventory::decode(7, &page), Ok(inv));
    }
    #[test]
    fn reject_alias_or_unusable_view() {
        let mut inv = fixture();
        let r = inv.devices[0].unwrap().regions[0];
        inv.devices[1].as_mut().unwrap().regions[0] = r;
        assert!(inv.check().is_err());
        for bad in [
            Region {
                pa: u64::MAX - 511,
                ..r
            },
            Region { va: LIMIT, ..r },
            Region { va: APERTURE, ..r },
            Region { bytes: 0x80, ..r },
        ] {
            let mut inv = fixture();
            inv.devices[0].as_mut().unwrap().regions[0] = bad;
            assert!(inv.check().is_err(), "{bad:?}");
        }
        assert!(inv.devices[0].unwrap().grant(0, 3).is_err());
    }
}

#[cfg(test)]
#[test]
fn power_grants_are_exclusive_and_boot_bound() {
    let mut h = Inventory {
        console: Console {
            kind: PORT_16550,
            width: 1,
            shift: 0,
            address: 0x3f8,
        },
        pm1a_port: Q35_PM1A,
        ..Default::default()
    };
    let mut page = [0; PAGE];
    h.encode(7, &mut page).unwrap();
    assert_eq!(Inventory::decode(7, &page), Ok(h));
    h.pm1a_port ^= 2;
    assert!(h.check().is_err());
    h.pm1a_port = Q35_PM1A;
    h.sleep = Region {
        pa: VIRT_SLEEP,
        va: APERTURE + 0x1c,
        bytes: 1,
    };
    assert!(h.check().is_err());
    h.pm1a_port = 0;
    h.encode(8, &mut page).unwrap();
    assert_eq!(Inventory::decode(8, &page), Ok(h));
    assert!(Inventory::decode(7, &page).is_err());
    h.sleep.va += 1;
    assert!(h.check().is_err());
    h.sleep.va -= 1;
    h.sleep.bytes = 2;
    assert!(h.check().is_err());
}
