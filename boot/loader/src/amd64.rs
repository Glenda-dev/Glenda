//! Q35 UEFI handoff. Parse bounded copies of the firmware records before
//! authorizing mappings or enabling the devices' DMA engines.

use crate::Result;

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

pub fn bar4(data: &[u8; 256], device: u16) -> Result<u64> {
    let word = |i: usize| u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
    if word(0) != 0x1af4 | (u32::from(device) << 16)
        || !matches!(device, 0x1041 | 0x1042 | 0x1044)
        || data[14] & 0x7f != 0
        || data[6] & 0x10 == 0
        || word(32) & 7 != 4
    {
        return Err("expected modern VirtIO PCI function");
    }
    let base = (u64::from(word(36)) << 32) | u64::from(word(32) & !15);
    if base == 0 || base & 0x3fff != 0 || base >= (1 << 48) {
        return Err("invalid VirtIO PCI BAR4");
    }
    let mut cap = usize::from(data[52]);
    let mut visited = 0u64;
    let mut found = 0u8;
    while cap != 0 {
        if !(64..=252).contains(&cap) || cap & 3 != 0 || visited & (1 << (cap / 4)) != 0 {
            return Err("invalid PCI capability chain");
        }
        visited |= 1 << (cap / 4);
        if data[cap] == 9 {
            let kind = data[cap + 3];
            let size = usize::from(data[cap + 2]);
            if size < 4 || cap + size > 256 {
                return Err("invalid vendor capability size");
            }
            if (1..=4).contains(&kind) {
                let offset = match kind {
                    1 => 0,
                    2 => 0x3000,
                    3 => 0x1000,
                    _ => 0x2000,
                };
                if found & (1 << kind) != 0
                    || size < 16
                    || data[cap + 4] != 4
                    || word(cap + 8) != offset
                    || word(cap + 12) != 4096
                    || kind == 2 && (size < 20 || word(cap + 16) != 4)
                {
                    return Err("unexpected VirtIO PCI capability");
                }
                found |= 1 << kind;
            }
        }
        cap = usize::from(data[cap + 1]);
    }
    if found != 0x1e && !(device == 0x1044 && found == 0x0e) {
        return Err("missing VirtIO PCI capability");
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
