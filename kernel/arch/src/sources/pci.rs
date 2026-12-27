//! Modern PCI common configuration and notification view for virtio-rng.
//! There is no dependency on a BAR number, bus address, or CPU architecture.
use super::{Device, barrier};

fn load<T: Copy>(addr: u64) -> T {
    barrier();
    // SAFETY: All callers use fixed, aligned fields in the checked device grants.
    let result = unsafe { (addr as *const T).read_volatile() };
    barrier();
    result
}

fn store<T>(addr: u64, value: T) {
    barrier();
    // SAFETY: Only queue zero is used. Its doorbell offset is validated before use.
    unsafe { (addr as *mut T).write_volatile(value) };
    barrier();
}

fn doorbell(d: &Device) -> Option<u64> {
    let notify = d.regions[1];
    let offset = u64::from(load::<u16>(d.regions[0].va + 30)) * u64::from(d.multiplier);
    (offset + 2 <= notify.bytes).then(|| notify.va + offset)
}

pub(super) fn read(d: &Device, offset: usize) -> u32 {
    let common = d.regions[0].va;
    match offset {
        0x10 => load(common + 4),
        0x34 if doorbell(d).is_some() => load::<u16>(common + 24).into(),
        0x44 => load::<u16>(common + 28).into(),
        0x70 => load::<u8>(common + 20).into(),
        _ => 0,
    }
}

pub(super) fn write(d: &Device, offset: usize, v: u32) {
    let common = d.regions[0].va;
    match offset {
        0x14 => store(common, v),
        0x24 => store(common + 8, v),
        0x20 => store(common + 12, v),
        0x30 => store(common + 22, v as u16),
        0x38 => store(common + 24, v as u16),
        0x44 => store(common + 28, v as u16),
        0x50 => {
            if let Some(addr) = doorbell(d) {
                store(addr, v as u16);
            }
        }
        0x70 => store(common + 20, v as u8),
        0x80 | 0x84 => store(common + 32 + (offset as u64 & 4), v),
        0x90 | 0x94 => store(common + 40 + (offset as u64 & 4), v),
        0xa0 | 0xa4 => store(common + 48 + (offset as u64 & 4), v),
        _ => unreachable!(),
    }
}
