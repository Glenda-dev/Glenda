//! Disposable Q35 fixture. The loader has already checked the XSDT,
//! physical bounds, table lengths, disjointness, and ACPI checksums.
use crate::Result;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

static BASE: AtomicU64 = AtomicU64::new(0);
static SLOTS: AtomicU64 = AtomicU64::new(0);
static CFG: AtomicU64 = AtomicU64::new(0);
static BAR: AtomicU64 = AtomicU64::new(0);

fn parse(b: &[u8]) -> Result<(u64, u64)> {
    // One segment-zero DRHD with explicit bus-zero endpoint scopes and
    // one IOAPIC. No bridges, ATSR, reserved-memory ranges, or aliases.
    if b.len() < 72
        || b[..4] != *b"DMAR"
        || b[8] != 1
        || &b[10..24] != b"BOCHS BXPC    "
        || b[36] != 38
        || b[37..50] != [0; 13]
        || usize::from(u16::from_le_bytes([b[50], b[51]])) != b.len() - 48
        || b[52..56] != [0; 4]
        || !b.len().is_multiple_of(8)
    {
        return Err("unsupported test DMAR");
    }
    let base = u64::from_le_bytes(b[56..64].try_into().unwrap());
    if base != 0xfed9_0000 {
        return Err("not Q35 DRHD");
    }
    let mut slots = 0;
    let mut apic = false;
    for s in b[64..].chunks_exact(8) {
        if s == [3, 8, 0, 0, 0, 255, 0, 0] && !apic {
            apic = true;
            continue;
        }
        if s[..6] != [1, 8, 0, 0, 0, 0] || s[6] > 31 || s[7] > 7 {
            return Err("unsupported DMA scope");
        }
        if s[7] == 0 {
            let bit = 1u64 << s[6];
            if slots & bit != 0 {
                return Err("duplicate endpoint");
            }
            slots |= bit;
        } else if s[6] != 31 {
            return Err("multifunction endpoint");
        }
    }
    if !apic {
        return Err("not the Q35 fixture");
    }
    Ok((base, slots))
}
pub fn dmar(b: &[u8]) -> Result<()> {
    // Different host address width: leave the three mappings absent.
    let (base, slots) = if b.get(36) == Some(&47) {
        (u64::MAX, 0)
    } else {
        parse(b)?
    };
    if BASE.swap(base, Relaxed) != 0 {
        return Err("duplicate DMAR");
    }
    SLOTS.store(slots, Relaxed);
    Ok(())
}

pub fn edu(ecam: &[crate::acpi::Ecam], bdf: u32, cfg: &[u8; 256], desc: &[u8; 46]) -> Result<()> {
    let [bus] = ecam else { return Err("test MCFG") };
    let r = crate::amd64::resource(cfg, 0, desc)?;
    if bdf == 0
        || bdf >= 248
        || bdf & 7 != 0
        || cfg[14] != 0
        || cfg[..4] != [0x34, 0x12, 0xe8, 0x11]
        || bus.segment != 0
        || bus.first != 0
        || bus.last != 255
        || bus.base & 0xfff_ffff != 0
        || r.bytes != 0x100000
        || r.pa != u64::from(u32::from_le_bytes(cfg[16..20].try_into().unwrap()))
        || CFG.swap(bus.base + (u64::from(bdf) << 12), Relaxed) != 0
    {
        return Err("unrecognized EDU");
    }
    if SLOTS.load(Relaxed) & (1u64 << (bdf >> 3)) != 0 {
        BAR.store(r.pa, Relaxed);
    }
    Ok(())
}
pub fn pages() -> Option<[u64; 3]> {
    let pa = [BASE.load(Relaxed), CFG.load(Relaxed), BAR.load(Relaxed)];
    (!pa.contains(&0)).then_some(pa)
}
