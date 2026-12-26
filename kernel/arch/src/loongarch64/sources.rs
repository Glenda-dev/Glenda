//! QEMU virt LS7A TOY calendar and modern virtio-rng PCI common configuration.
//! MMIO is used only after the loader has validated BAR4 and the boot record.
use super::{RTC, SECOND, barrier};
use crate::platform::BASE;

pub(super) const BAR: u64 = BASE + 0x61c2_0000;

fn load<T: Copy>(addr: u64) -> T {
    barrier();
    // SAFETY: All callers use fixed, aligned fields in the checked device grants.
    let result = unsafe { (addr as *const T).read_volatile() };
    barrier();
    result
}

fn store<T>(offset: u64, value: T) {
    barrier();
    // SAFETY: Only queue zero is used. Its doorbell offset is validated before use.
    unsafe { ((BAR + offset) as *mut T).write_volatile(value) };
    barrier();
}

pub(super) fn read(offset: usize) -> u32 {
    match offset {
        0x10 => load(BAR + 4),
        0x34 if load::<u16>(BAR + 30) < 1024 => load::<u16>(BAR + 24).into(),
        0x44 => load::<u16>(BAR + 28).into(),
        0x70 => load::<u8>(BAR + 20).into(),
        _ => 0,
    }
}

pub(super) fn write(offset: usize, v: u32) {
    match offset {
        0x14 => store(0, v),
        0x24 => store(8, v),
        0x20 => store(12, v),
        0x30 => store(22, v as u16),
        0x38 => store(24, v as u16),
        0x44 => store(28, v as u16),
        0x50 => {
            let notify = load::<u16>(BAR + 30);
            if notify < 1024 {
                store(0x3000 + 4 * u64::from(notify), v as u16);
            }
        }
        0x70 => store(20, v as u8),
        0x80 | 0x84 => store(32 + (offset as u64 & 4), v),
        0x90 | 0x94 => store(40 + (offset as u64 & 4), v),
        0xa0 | 0xa4 => store(48 + (offset as u64 & 4), v),
        _ => unreachable!(),
    }
}

pub(super) fn epoch() -> Result<u64, &'static str> {
    for _ in 0..8 {
        let year = load::<u32>(RTC + 0x130);
        let time = u64::from(load::<u32>(RTC + 0x12c));
        if year != load::<u32>(RTC + 0x130) {
            continue;
        }
        if !(100..200).contains(&year) {
            break;
        }
        let year = u64::from(year - 100);
        let (mon, day, hour, min, sec) = (
            time >> 26,
            time >> 21 & 31,
            time >> 16 & 31,
            time >> 10 & 63,
            time >> 4 & 63,
        );
        let months = [
            31,
            28 + u64::from(year.is_multiple_of(4)),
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
        if !(1..=12).contains(&mon)
            || day == 0
            || day > months[mon as usize - 1]
            || hour >= 24
            || min >= 60
            || sec >= 60
        {
            break;
        }
        let days = 10957
            + 365 * year
            + year.div_ceil(4)
            + months[..mon as usize - 1].iter().sum::<u64>()
            + day
            - 1;
        return Ok((((days * 24 + hour) * 60 + min) * 60 + sec) * SECOND);
    }
    Err("invalid LS7A calendar")
}
