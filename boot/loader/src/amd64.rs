//! UEFI handoff. Parse bounded copies of the firmware records before
//! authorizing mappings or enabling the devices' DMA engines.

use crate::Result;
use glenda_boot_options::hardware::{Device, IDS, Msix, PCI, Region};

/// Only xAPIC requires a mapped register page. x2APIC uses MSRs instead.
pub fn apic_window(base: u64, pa_bits: u8) -> Result<Option<u64>> {
    let pa = base & !4095;
    if !(36..=48).contains(&pa_bits)
        || pa == 0
        || pa >> pa_bits != 0
        || base & 0x900 != 0x900
        || base & 0x2ff != 0
    {
        return Err("invalid BSP Local APIC");
    }
    Ok((base & 0x400 == 0).then_some(pa))
}

pub fn check_rsdp(data: &[u8]) -> Result<()> {
    let valid = |bytes: &[u8]| bytes.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) == 0;
    if data.len() != 36
        || &data[..8] != b"RSD PTR "
        || data[15] < 2
        || data[20..24] != 36u32.to_le_bytes()
        || !valid(&data[..20])
        || !valid(data)
        || data[24..32] == [0; 8]
    {
        return Err("invalid ACPI 2.0 root pointer");
    }
    Ok(())
}

/// Order here is the product allow-mask order. Transitional and unrelated
/// functions never become authorization candidates.
pub fn virtio_slot(identity: [u8; 4]) -> Option<usize> {
    let id = u32::from_le_bytes(identity);
    IDS.iter()
        .position(|n| id == (u32::from(*n) + 0x1040) << 16 | 0x1af4)
}

fn word(data: &[u8; 256], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

/// Skip high halves of earlier 64-bit BARs even if they look like a
/// valid independent memory resource.
fn memory_bar(data: &[u8; 256], index: u8) -> Result<(u64, u64)> {
    let mut i = 0;
    while i < 6 && i <= index {
        let at = 16 + usize::from(i) * 4;
        let value = word(data, at);
        let wide = value & 7 == 4;
        if i == index {
            if value & 7 != 0 && !wide || wide && i == 5 {
                return Err("VirtIO BAR is not memory");
            }
            let mut start = u64::from(value & !15);
            if wide {
                start |= u64::from(word(data, at + 4)) << 32;
            }
            return Ok((start, if wide { 64 } else { 32 }));
        }
        i += if wide { 2 } else { 1 };
    }
    Err("invalid VirtIO BAR index")
}

/// EFI PCI I/O returns a QWord Address Space Descriptor. Its base is a
/// host address; translation to PCI may be a negative two's-complement delta.
fn resource(data: &[u8; 256], index: u8, desc: &[u8; 46]) -> Result<Region> {
    let (bus, width) = memory_bar(data, index)?;
    let qword = |at: usize| u64::from_le_bytes(desc[at..at + 8].try_into().unwrap());
    let pa = qword(14);
    let bytes = qword(38);
    if desc[..4] != [0x8a, 43, 0, 0]
        || qword(6) != width
        || pa == 0
        || bus == 0
        || !bytes.is_power_of_two()
        || bytes < 16
        || !bus.is_multiple_of(bytes)
        || pa.checked_add(bytes).is_none()
        || bus
            .checked_add(bytes)
            .is_none_or(|end| width == 32 && end > 1 << 32)
        || pa.wrapping_add(qword(30)) != bus
    {
        return Err("invalid EFI VirtIO BAR resource");
    }
    Ok(Region { pa, va: 0, bytes })
}

/// Decode modern VirtIO PCI capabilities without sizing or enabling BARs.
/// Query firmware once per referenced BAR, including split layouts.
pub fn virtio_pci(
    data: &[u8; 256],
    bdf: u32,
    descriptor: impl FnMut(u8) -> Result<[u8; 46]>,
) -> Result<Device> {
    Ok(virtio_with_irq(data, bdf, descriptor, false)?.0)
}

pub fn virtio_with_irq(
    data: &[u8; 256],
    bdf: u32,
    mut descriptor: impl FnMut(u8) -> Result<[u8; 46]>,
    requested: bool,
) -> Result<(Device, Option<Msix>)> {
    let mut msix = None;
    let mut msi_active = false;
    let slot = virtio_slot(data[..4].try_into().unwrap()).ok_or("unknown PCI identity")?;
    if data[14] & 0x7f != 0 || data[6] & 0x10 == 0 {
        return Err("invalid VirtIO PCI header");
    }
    let mut result = Device {
        id: IDS[slot],
        transport: PCI,
        bdf,
        ..Device::default()
    };
    let mut bars = [None; 6];
    let mut cap = usize::from(data[52]);
    let mut occupied = 0u64;
    while cap != 0 {
        if !(64..=252).contains(&cap) || cap & 3 != 0 {
            return Err("invalid PCI capability pointer");
        }
        let vendor = data[cap] == 9;
        let size = if data[cap] == 0x11 {
            12
        } else if data[cap] == 5 {
            let flags = u16::from_le_bytes([data[cap + 2], data[cap + 3]]);
            msi_active |= flags & 1 != 0;
            10 + if flags & 128 != 0 { 4 } else { 0 } + if flags & 256 != 0 { 10 } else { 0 }
        } else if vendor {
            usize::from(data[cap + 2])
        } else {
            4
        };
        if size < 4 || cap + size > 256 {
            return Err("invalid PCI capability size");
        }
        let mask = ((1u64 << size.div_ceil(4)) - 1) << (cap / 4);
        if occupied & mask != 0 {
            return Err("cyclic or overlapping PCI capabilities");
        }
        occupied |= mask;
        if requested && matches!(slot, 0 | 2) && data[cap] == 0x11 {
            if msix.is_some() {
                return Err("duplicate MSI-X capability");
            }
            let c = glenda_interrupt::msix::Capability::parse(data, cap as u8, |index| {
                let entry = &mut bars[usize::from(index)];
                if entry.is_none() {
                    memory_bar(data, index)?;
                    *entry = Some(resource(data, index, &descriptor(index)?)?);
                }
                let r = entry.unwrap();
                Ok((r.pa, r.bytes))
            })?;
            if c.control & 0x8000 != 0 {
                return Err("PCI MSI-X owned");
            }
            msix = Some(Msix {
                bdf,
                offset: c.offset,
                control: c.control,
                table_word: word(data, cap + 4),
                pending_word: word(data, cap + 8),
                table: Region {
                    pa: c.table.pa,
                    va: 0,
                    bytes: c.table.bytes,
                },
                pending: Region {
                    pa: c.pending.pa,
                    va: 0,
                    bytes: c.pending.bytes,
                },
                config: Region::default(),
            })
        }
        let kind = data[cap + 3];
        if vendor && (1..=4).contains(&kind) {
            if size < 16 || kind == 2 && size < 20 {
                return Err("short VirtIO capability");
            }
            let index = data[cap + 4];
            let target = usize::from(kind - 1);
            let offset = u64::from(word(data, cap + 8));
            let bytes = u64::from(word(data, cap + 12));
            let (minimum, align) = match kind {
                1 => (56, 4),
                2 => {
                    let n = word(data, cap + 16);
                    if n != 0 && (n < 2 || !n.is_power_of_two()) {
                        return Err("invalid notify multiplier");
                    }
                    result.multiplier = n;
                    (2, 2)
                }
                4 if result.id == 2 => (8, 4),
                4 if result.id == 1 => (12, 4),
                4 => (1, 4),
                _ => (1, 1),
            };
            if result.regions[target].bytes != 0 || bytes < minimum || offset % align != 0 {
                return Err("duplicate or invalid VirtIO capability");
            }
            let entry = bars
                .get_mut(usize::from(index))
                .ok_or("invalid VirtIO BAR")?;
            let bar = match *entry {
                Some(value) => value,
                None => {
                    memory_bar(data, index)?;
                    let value = resource(data, index, &descriptor(index)?)?;
                    *entry = Some(value);
                    value
                }
            };
            if offset + bytes > bar.bytes || (bar.pa + offset) % align != 0 {
                return Err("VirtIO capability outside BAR");
            }
            let pa = bar.pa + offset;
            if result
                .regions
                .iter()
                .any(|r| r.bytes > 0 && pa < r.pa + r.bytes && r.pa < pa + bytes)
            {
                return Err("overlapping VirtIO regions");
            }
            result.regions[target] = Region { pa, va: 0, bytes };
        }
        cap = usize::from(data[cap + 1]);
    }
    let required = if result.id == 4 { 3 } else { 4 };
    if result.regions[..required].iter().any(|r| r.bytes == 0) {
        return Err("missing VirtIO PCI capability");
    }
    // A block probe must not interpret an active legacy MSI owner as an
    // absent MSI-X capability and then authorize polling on that function.
    if msi_active && (msix.is_some() || requested && slot == 0) {
        return Err("PCI MSI owned");
    }
    Ok((result, msix))
}

/// Compatibility check for the old fixed BAR4 handoff. New discovery uses
/// the actual EFI resources and has no dependency on this layout.
pub fn bar4(data: &[u8; 256], device: u16) -> Result<u64> {
    let (base, width) = memory_bar(data, 4)?;
    if width != 64 || base >= 1 << 48 {
        return Err("invalid VirtIO PCI BAR4");
    }
    let decoded = virtio_pci(data, 0, |index| {
        if index != 4 {
            return Err("not BAR4");
        }
        let mut d = [0u8; 46];
        d[..4].copy_from_slice(&[0x8a, 43, 0, 0]);
        d[6] = 64;
        d[14..22].copy_from_slice(&base.to_le_bytes());
        d[38..46].copy_from_slice(&0x4000u64.to_le_bytes());
        Ok(d)
    })?;
    if decoded.id + 0x1040 != device || decoded.multiplier != 4 {
        return Err("unexpected VirtIO PCI function");
    }
    for (r, offset) in decoded.regions.iter().zip([0, 0x3000, 0x1000, 0x2000]) {
        if r.bytes != 0 && (r.bytes != 4096 || r.pa != base + offset) {
            return Err("unexpected VirtIO PCI layout");
        }
    }
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_both_acpi_checksums() {
        let mut buf = [0u8; 36];
        buf[..8].copy_from_slice(b"RSD PTR ");
        buf[15] = 2;
        buf[20] = 36;
        buf[25] = 1;
        buf[8] = 0u8.wrapping_sub(buf[..20].iter().copied().fold(0u8, u8::wrapping_add));
        buf[32] = 0u8.wrapping_sub(37);
        assert_eq!(check_rsdp(&buf), Ok(()));
        buf[8] ^= 1;
        assert!(check_rsdp(&buf).is_err());
        buf[8] ^= 1;
        buf[32] ^= 1;
        assert!(check_rsdp(&buf).is_err());
    }
    #[test]
    fn validates_virtio_layout_before_bus_mastering() {
        let mut c = [0u8; 256];
        c[0..4].copy_from_slice(&0x10421af4u32.to_le_bytes());
        c[6] = 16;
        c[32] = 12;
        c[36] = 9;
        c[52] = 64;
        for (i, off) in [0u32, 0x3000, 0x1000, 0x2000].into_iter().enumerate() {
            let at = 64 + i * 20;
            c[at..at + 5].copy_from_slice(&[
                9,
                if i < 3 { at as u8 + 20 } else { 0 },
                20,
                1 + i as u8,
                4,
            ]);
            c[at + 8..at + 12].copy_from_slice(&off.to_le_bytes());
            c[at + 13] = 16;
            c[at + 16] = 4;
        }
        assert_eq!(bar4(&c, 0x1042), Ok(9 << 32));
        for byte in [0, 6, 32, 52, 68, 73, 77, 100, 125] {
            let mut bad = c;
            bad[byte] ^= if byte == 6 { 16 } else { 1 };
            assert!(bar4(&bad, 0x1042).is_err(), "{byte}");
        }
        c[125] = 64;
        assert!(bar4(&c, 0x1042).is_err());
    }
}
