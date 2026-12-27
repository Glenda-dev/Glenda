//! ACPI resources validated before ExitBootServices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ecam {
    pub base: u64,
    pub segment: u16,
    pub first: u8,
    pub last: u8,
}

use crate::{Result, amd64, platform::Isa};
use arrayvec::ArrayVec;
use glenda_boot_options::hardware::{Console, PORT_16550, UART_16550};
use glenda_boot_options::hardware::{Pch, Q35_PM1A, Region, VIRT_SLEEP};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Source {
    Spcr,
    Dbg2,
    Q35,
    LoongVirt,
}

#[derive(Debug)]
pub struct Tables {
    pub cpus: ArrayVec<u64, 256>,
    pub local_apic: Option<u64>,
    pub ecam: ArrayVec<Ecam, 16>,
    pub console: Console,
    pub source: Source,
    pub qemu: bool,
    pub pch: Option<Pch>,
    pub remapping: bool,
    pub pm1a_port: u16,
    pub sleep: Region,
    pub pm1a: Option<(u8, u64)>,
}

pub fn readable(
    address: u64,
    len: usize,
    bits: u8,
    regions: impl Iterator<Item = (u32, u64, u64)>,
) -> Result<()> {
    let end = address.checked_add(len as u64).ok_or("ACPI overflow")?;
    if address == 0 || len == 0 || !(32..=52).contains(&bits) || end > 1 << bits {
        return Err("ACPI physical address");
    }
    let mut found = false;
    for (kind, base, pages) in regions {
        let limit = pages
            .checked_mul(4096)
            .and_then(|n| base.checked_add(n))
            .ok_or("EFI range overflow")?;
        if address < limit && base < end {
            if found || !matches!(kind, 9 | 10) || address < base || end > limit || base % 4096 != 0
            {
                return Err("outside ACPI memory");
            }
            found = true;
        }
    }
    if !found {
        return Err("unmapped ACPI table");
    }
    Ok(())
}

fn word(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(b[i..i + 2].try_into().unwrap())
}
fn dword(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn qword(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

// ACPI 6.5 MADT types 20 and 21. The supported virt profile has one
// EIO node (node 0), and one MSI domain. Neither supplies CPU mappings.
fn pch_topology(madt: &[u8], limit: u64, optional: bool) -> Result<Option<Pch>> {
    let mut entries = madt.get(44..).ok_or("short MADT")?;
    let (mut cascade, mut range) = (None, None);
    while !entries.is_empty() {
        let len = usize::from(*entries.get(1).ok_or("short MADT entry")?);
        if len < 2 || len > entries.len() {
            return Err("MADT entry length");
        }
        let (e, rest) = entries.split_at(len);
        entries = rest;
        match e[0] {
            20 if len == 13
                && e[2] == 1
                && e[4] == 0
                && qword(e, 5) & 1 != 0
                && cascade.is_none() =>
            {
                cascade = Some(e[3])
            }
            21 if len == 19 && e[2] == 1 && range.is_none() => {
                range = Some((qword(e, 3), dword(e, 11), dword(e, 15)))
            }
            20 | 21 => return Err("unsupported MADT interrupt domain"),
            _ => (),
        }
    }
    // Missing records can disable the preference. An invalid record must
    // still fail even when its partner is absent.
    if optional && (range.is_none() || cascade.is_none()) {
        if cascade.is_some_and(|line| !(2..=5).contains(&line))
            || range.is_some_and(|(address, first, count)| {
                address == 0
                    || address >= limit
                    || address >= 1 << 48
                    || address % 4096 != 0
                    || first < 32
                    || count == 0
                    || u64::from(first) + u64::from(count) > 256
            })
        {
            return Err("invalid partial PCH MSI topology");
        }
        return Ok(None);
    }
    let (address, first, count) = range.ok_or("missing MADT MSI PIC")?;
    if address >= limit {
        return Err("MSI PIC address width");
    }
    let pch = Pch {
        address,
        first: u16::try_from(first).map_err(|_| "MSI vector overflow")?,
        count: u16::try_from(count).map_err(|_| "MSI count overflow")?,
        cascade: cascade.ok_or("missing MADT EIO PIC")?,
    };
    pch.check()?;
    Ok(Some(pch))
}
fn processors(mut b: &[u8], isa: Isa, limit: u64) -> Result<(ArrayVec<u64, 256>, Option<u64>)> {
    if b.len() < 44 {
        return Err("short MADT");
    }
    let mut lapic = u64::from(dword(b, 36));
    let mut changed = false;
    let mut cpus = ArrayVec::new();
    let mut uids = ArrayVec::<u32, 256>::new();
    b = &b[44..];
    while !b.is_empty() {
        let n = usize::from(*b.get(1).ok_or("short MADT entry")?);
        if n < 2 || n > b.len() {
            return Err("MADT entry length");
        }
        let e = &b[..n];
        b = &b[n..];
        let (id, uid, flags) = match (e[0], isa, n) {
            (0, Isa::X86_64, 8) => (u32::from(e[3]), u32::from(e[2]), dword(e, 4)),
            (9, Isa::X86_64, 16) => (dword(e, 4), dword(e, 12), dword(e, 8)),
            (5, Isa::X86_64, 12) if !changed => {
                lapic = qword(e, 4);
                changed = true;
                continue;
            }
            (17, Isa::Loongarch64, 15) if e[2] == 1 => (dword(e, 7), dword(e, 3), dword(e, 11)),
            (0 | 5 | 9 | 17 | 11, _, _) => return Err("unexpected MADT processor record"),
            _ => continue,
        };
        if flags & 1 == 0 {
            continue;
        }
        let hwid = u64::from(id);
        if id == u32::MAX || (e[0] == 0 && id == 255) || cpus.contains(&hwid) || uids.contains(&uid)
        {
            return Err("invalid or duplicate ACPI CPU");
        }
        cpus.try_push(hwid).map_err(|_| "too many CPUs")?;
        uids.push(uid);
    }
    if cpus.is_empty() {
        return Err("no enabled MADT CPUs");
    }
    if isa == Isa::X86_64 && (lapic == 0 || lapic % 4096 != 0 || lapic >= limit) {
        return Err("invalid local APIC");
    }
    Ok((cpus, (isa == Isa::X86_64).then_some(lapic)))
}

fn windows(b: &[u8], limit: u64) -> Result<ArrayVec<Ecam, 16>> {
    if b.len() < 60 || !(b.len() - 44).is_multiple_of(16) || b[36..44] != [0; 8] {
        return Err("invalid MCFG length or header");
    }
    let mut out = ArrayVec::<Ecam, 16>::new();
    for row in b[44..].chunks_exact(16) {
        let e = Ecam {
            base: qword(row, 0),
            segment: word(row, 8),
            first: row[10],
            last: row[11],
        };
        if e.first > e.last
            || e.base == 0
            || e.base % 0x100000 != 0
            || row[12..] != [0; 4]
            || e.base >= limit
            || e.end() > limit
        {
            return Err("invalid ECAM window");
        }
        if out.iter().any(|p| {
            p.start() < e.end() && e.start() < p.end()
                || p.segment == e.segment && p.first <= e.last && e.first <= p.last
        }) {
            return Err("conflicting ECAM windows");
        }
        out.try_push(e).map_err(|_| "too many MCFG windows")?;
    }
    Ok(out)
}
impl Ecam {
    fn start(&self) -> u64 {
        self.base + (u64::from(self.first) << 20)
    }
    fn end(&self) -> u64 {
        self.base + ((u64::from(self.last) + 1) << 20)
    }
}

fn uart(gas: &[u8], isa: Isa) -> Result<Console> {
    let (width, shift) = match (gas[1], gas[2], gas[3]) {
        (8, 0, 0 | 1) => (1, 0),
        (32, 0, 0 | 3) => (4, 2),
        _ => return Err("unsupported UART access"),
    };
    let kind = match (gas[0], isa) {
        (1, Isa::X86_64) => PORT_16550,
        (0, _) => UART_16550,
        _ => return Err("UART address space"),
    };
    let c = Console {
        kind,
        width,
        shift,
        address: qword(gas, 4),
    };
    c.check()?;
    Ok(c)
}
fn debug(b: &[u8], isa: Isa) -> Result<Option<Console>> {
    if b.len() < 44 {
        return Err("short DBG2");
    }
    let offset = dword(b, 36) as usize;
    if !(44..=b.len()).contains(&offset) {
        return Err("DBG2 offset");
    }
    let mut data = &b[offset..];
    let mut console = None;
    for _ in 0..dword(b, 40) {
        if data.len() < 22 {
            return Err("short DBG2 device");
        }
        let n = word(data, 1) as usize;
        if !(22..=data.len()).contains(&n) {
            return Err("DBG2 device length");
        }
        let e = &data[..n];
        data = &data[n..];
        if word(e, 12) != 0x8000 || !matches!(word(e, 14), 0 | 1 | 0x12) {
            continue;
        }
        let gas = word(e, 18) as usize;
        let size = word(e, 20) as usize;
        if e[3] != 1 || gas < 22 || gas + 12 > n || size < gas + 12 || size + 4 > n {
            return Err("DBG2 address bounds");
        }
        let c = uart(&e[gas..gas + 12], isa)?;
        if dword(e, size) < 8 << c.shift || console.replace(c).is_some() {
            return Err("ambiguous DBG2 UART");
        }
    }
    Ok(console)
}

/// An enabled but unhealthy CPU is already rejected by MP Services.
/// The firmware orders need not agree. Boot CPU ordering stays with PI.
pub fn match_processors(madt: &[u64], mp: &[u64]) -> Result<()> {
    if mp.is_empty()
        || mp.len() != madt.len()
        || mp
            .iter()
            .enumerate()
            .any(|(i, id)| !madt.contains(id) || mp[..i].contains(id))
    {
        return Err("MP Services disagrees with MADT");
    }
    Ok(())
}

fn control(b: &[u8]) -> Result<Option<(u8, u64)>> {
    if b.len() < 116 {
        return Err("short FADT");
    }
    let old = u64::from(dword(b, 64));
    if b.len() >= 184 {
        let a = qword(b, 176);
        if a != 0 {
            if b[172] > 1 || old != 0 && a != old {
                return Err("FADT PM1a conflict");
            }
            return Ok(Some((b[172], a)));
        }
    }
    Ok((old != 0).then_some((1, old)))
}

// Board policy, not a general AML interpreter. Only the QEMU BXPC board
// profiles below have a known S5 encoding. Match each firmware producer,
// bus layout and full control GAS before retaining any write authority.
fn bxpc(t: &[u8]) -> bool {
    &t[10..24] == b"BOCHS BXPC    "
        && dword(t, 24) == 1
        && &t[28..32] == b"BXPC"
        && dword(t, 32) == 1
}

fn board_power(isa: Isa, f: &[u8], ecam: &[Ecam]) -> Option<(u16, Region)> {
    let [bus] = ecam else { return None };
    if bus.segment != 0 || bus.first != 0 || !bxpc(f) {
        return None;
    }
    let gas = |offset: usize, space: u8, bytes: u8, expected: u64| {
        f[offset..offset + 3] == [space, bytes * 8, 0]
            && (f[offset + 3] == 0 || f[offset + 3] == bytes)
            && qword(f, offset + 4) == expected
    };
    match isa {
        Isa::X86_64
            if f[8] == 3
                && f.len() == 244
                && bus.last == 255
                && dword(f, 112) & (1 << 20) == 0
                && f[88..92] == [4, 2, 0, 4]
                && dword(f, 56) == 0x600
                && dword(f, 64) == u32::from(Q35_PM1A)
                && dword(f, 68) == 0
                && dword(f, 76) == 0x608
                && gas(172, 1, 2, u64::from(Q35_PM1A))
                && f[184..196] == [0; 12] =>
        {
            Some((qword(f, 176) as u16, Region::default()))
        }
        Isa::Loongarch64
            if f[8] == 5
                && f.len() == 268
                && bus.last == 127
                && bus.base == 0x2000_0000
                && dword(f, 112) & (1 << 20) != 0
                && f[64..72] == [0; 8]
                && f[89] == 0
                && f[172..196] == [0; 24]
                && gas(244, 0, 1, VIRT_SLEEP)
                && gas(256, 0, 1, VIRT_SLEEP + 1) =>
        {
            Some((
                0,
                Region {
                    pa: qword(f, 248),
                    bytes: 1,
                    va: 0,
                },
            ))
        }
        _ => None,
    }
}

/// Only the PC loader uses this policy. Closed products have no block
/// grant. Preserve explicitly requested diagnostics even on those boots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockPolicy {
    Off,
    Prefer,
    Required,
}

impl BlockPolicy {
    pub fn configured(allowed: u8) -> Self {
        match option_env!("GLENDA_BLK_MSIX") {
            Some("1") => Self::Required,
            Some("0") => Self::Off,
            None if allowed & 1 == 0 => Self::Off,
            _ => Self::Prefer, // build.rs validates explicit values
        }
    }
}

/// Every full table is fetched through the same bounded mapping as its header.
/// Retain only copied values and the original checked RSDP.
pub fn parse<'a>(
    address: u64,
    isa: Isa,
    bits: u8,
    read: impl Fn(u64, usize) -> Result<&'a [u8]>,
) -> Result<(&'a [u8], Tables)> {
    parse_for_devices(address, isa, bits, 1, read)
}

/// EFI supplies the installed driver mask before inspecting interrupt
/// domains. CPU, console and table integrity checks are unconditional.
pub fn parse_for_devices<'a>(
    address: u64,
    isa: Isa,
    bits: u8,
    allowed: u8,
    read: impl Fn(u64, usize) -> Result<&'a [u8]>,
) -> Result<(&'a [u8], Tables)> {
    let policy = BlockPolicy::configured(allowed);
    if !(32..=52).contains(&bits) || !matches!(isa, Isa::Loongarch64 | Isa::X86_64) {
        return Err("unsupported ACPI platform");
    }
    let limit = 1u64 << bits;
    let root = read(address, 36)?;
    amd64::check_rsdp(root)?;
    let mut ranges = ArrayVec::<(u64, u64), 259>::new();
    ranges.push((address, address.checked_add(36).ok_or("RSDP overflow")?));
    let mut table = |addr: u64| -> Result<&'a [u8]> {
        let hdr = read(addr, 36)?;
        if hdr.len() != 36 {
            return Err("short ACPI header");
        }
        let n = dword(hdr, 4) as usize;
        let end = addr.checked_add(n as u64).ok_or("ACPI length overflow")?;
        if !(36..=1 << 20).contains(&n)
            || addr == 0
            || end > limit
            || ranges.iter().any(|&(lo, hi)| addr < hi && lo < end)
        {
            return Err("invalid or overlapping ACPI table");
        }
        ranges
            .try_push((addr, end))
            .map_err(|_| "ACPI table capacity")?;
        let b = read(addr, n)?;
        if b.len() != n || b[..36] != *hdr || b.iter().fold(0u8, |v, x| v.wrapping_add(*x)) != 0 {
            return Err("ACPI checksum");
        }
        Ok(b)
    };
    let xsdt = table(qword(root, 24))?;
    if &xsdt[..4] != b"XSDT" || !(xsdt.len() - 36).is_multiple_of(8) || xsdt.len() > 36 + 8 * 256 {
        return Err("invalid XSDT");
    }
    let mut slots = [None; 5];
    let mut remapping = false;
    for addr in xsdt[36..].chunks_exact(8) {
        let b = table(qword(addr, 0))?;
        let i = match &b[..4] {
            b"APIC" => 0,
            b"MCFG" => 1,
            b"SPCR" => 2,
            b"DBG2" => 3,
            b"FACP" => 4,
            b"DMAR" | b"IVRS" => {
                if cfg!(target_arch = "x86_64") && policy == BlockPolicy::Required {
                    return Err("block MSI-X remapping unsupported");
                }
                remapping = true;
                continue;
            }
            _ => continue,
        };
        if slots[i].replace(b).is_some() {
            return Err("duplicate ACPI table");
        }
    }
    let [madt, mcfg, spcr, dbg2, fadt] = slots;
    let madt = madt.ok_or("missing MADT")?;
    let (cpus, local_apic) = processors(madt, isa, limit)?;
    let ecam = mcfg
        .map(|b| windows(b, limit))
        .transpose()?
        .unwrap_or_default();
    let (pm1a_port, sleep) = fadt
        .and_then(|f| {
            if !bxpc(madt) || !bxpc(mcfg?) {
                return None;
            }
            let power = board_power(isa, f, &ecam)?;
            let address = qword(f, 140);
            if address == 0 || u64::from(dword(f, 40)) != address {
                return None;
            }
            let dsdt = table(address).ok()?;
            (&dsdt[..4] == b"DSDT" && bxpc(dsdt)).then_some(power)
        })
        .unwrap_or_default();
    if ecam.iter().any(|e| {
        ranges
            .iter()
            .any(|&(lo, hi)| e.start() < hi && lo < e.end())
    }) {
        return Err("ECAM overlaps ACPI data");
    }
    let pm1a = fadt.map(control).transpose()?.flatten();
    let qemu = matches!(&madt[10..16], b"BOCHS " | b"QEMU  ");
    let (console, source) = if let Some(b) = spcr {
        if b.len() < 80 || !matches!(b[36], 0 | 1 | 0x12) {
            return Err("unsupported SPCR");
        }
        (uart(&b[40..52], isa)?, Source::Spcr)
    } else if let Some(c) = dbg2.map(|b| debug(b, isa)).transpose()?.flatten() {
        (c, Source::Dbg2)
    } else {
        // Legacy QEMU board descriptions without a serial table. The MADT
        // comes from the virtual board, unlike the firmware-generated XSDT.
        if !qemu || !ecam.iter().any(|e| e.segment == 0 && e.first == 0) {
            return Err("no firmware serial console");
        }
        let (kind, address, source) = match isa {
            Isa::X86_64 => (PORT_16550, 0x3f8, Source::Q35),
            Isa::Loongarch64 => (UART_16550, 0x1fe001e0, Source::LoongVirt),
            _ => return Err("unsupported console"),
        };
        (
            Console {
                kind,
                address,
                width: 1,
                shift: 0,
            },
            source,
        )
    };
    let overlaps = |a: u64| {
        ecam.iter().any(|e| a >= e.start() && a < e.end())
            || ranges
                .iter()
                .any(|&(lo, hi)| a / 4096 < hi.div_ceil(4096) && lo / 4096 <= a / 4096)
    };
    if sleep.bytes != 0
        && (sleep.pa >= limit || overlaps(sleep.pa) || sleep.pa / 4096 == console.address / 4096)
    {
        return Err("conflicting GED control page");
    }
    if local_apic.is_some_and(overlaps)
        || console.kind != PORT_16550
            && (console.address >= limit
                || overlaps(console.address)
                || local_apic == Some(console.address & !4095))
    {
        return Err("conflicting ACPI devices");
    }
    Ok((
        root,
        Tables {
            cpus,
            local_apic,
            remapping,
            pch: if isa == Isa::Loongarch64
                && (policy == BlockPolicy::Required
                    || (policy == BlockPolicy::Prefer && allowed & 1 != 0))
            {
                let optional = policy == BlockPolicy::Prefer;
                let pch = pch_topology(madt, limit, optional)?;
                if pch.is_some_and(|p| {
                    (!qemu && !optional)
                        || overlaps(p.address)
                        || p.address == console.address & !4095
                }) {
                    return Err("unsupported virt PCH MSI");
                }
                pch
            } else {
                None
            },
            ecam,
            console,
            source,
            qemu,
            pm1a_port,
            sleep,
            pm1a,
        },
    ))
}

#[cfg(test)]
mod pch_tests {
    use super::*;

    #[test]
    fn one_complete_msi_domain() {
        let mut m = [0u8; 76];
        m[44..49].copy_from_slice(&[20, 13, 1, 4, 0]);
        m[49] = 1;
        m[57..60].copy_from_slice(&[21, 19, 1]);
        m[60..68].copy_from_slice(&0x31000000u64.to_le_bytes());
        m[68] = 96;
        m[72] = 80;
        let limit = 1 << 40;
        assert_eq!(
            pch_topology(&m, limit, false),
            Ok(Some(Pch {
                address: 0x31000000,
                first: 96,
                count: 80,
                cascade: 4
            }))
        );
        for (i, b) in [
            (45, 0),
            (46, 0),
            (47, 9),
            (48, 1),
            (49, 0),
            (57, 20),
            (58, 18),
            (59, 0),
            (60, 1),
            (67, 1),
            (68, 0),
            (68, 240),
            (71, 1),
            (72, 0),
            (75, 1),
        ] {
            let mut bad = m;
            bad[i] = b;
            assert!(pch_topology(&bad, limit, false).is_err());
        }
        assert!(pch_topology(&m[..57], limit, false).is_err());
        assert_eq!(pch_topology(&m[..57], limit, true), Ok(None));
        assert_eq!(pch_topology(&m[..44], limit, true), Ok(None));
        assert!(pch_topology(&m[..58], limit, true).is_err());
        let mut partial = m;
        partial[47] = 9;
        assert!(pch_topology(&partial[..57], limit, true).is_err());
        partial[44] = 0;
        assert_eq!(pch_topology(&partial, limit, true), Ok(None));
        partial[60] = 1;
        assert!(pch_topology(&partial, limit, true).is_err());
        let mut duplicate = [0u8; 95];
        duplicate[..76].copy_from_slice(&m);
        duplicate[76..].copy_from_slice(&m[57..]);
        assert!(pch_topology(&duplicate, limit, false).is_err());
        assert!(pch_topology(&duplicate, limit, true).is_err());
    }
}
