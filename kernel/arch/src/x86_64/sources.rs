//! Prefer the EFI time sample. Only a recognized PC board uses the
//! CMOS fallback. RDRAND remains independent of the optional IRQ test.
#[path = "msix.rs"]
pub(crate) mod msix;
#[path = "rng.rs"]
pub(crate) mod rng;
use crate::machine::{input, output, ticks};
use glenda_core::{boot::BootInfo, clock::ClockScale};
use rand_chacha::{
    ChaCha20Rng,
    rand_core::{RngCore, SeedableRng},
};
use spin::{Mutex, Once};

struct Clock {
    epoch: u64,
    sample: u64,
    scale: ClockScale,
    rng: Mutex<ChaCha20Rng>,
}
static SOURCE: Once<Clock> = Once::new();

fn cmos(index: u8) -> u8 {
    output(0x70, index);
    input(0x71)
}

fn rtc() -> Result<u64, &'static str> {
    let sample = || {
        [
            cmos(0),
            cmos(2),
            cmos(4),
            cmos(7),
            cmos(8),
            cmos(9),
            cmos(11),
        ]
    };
    for _ in 0..10000 {
        if cmos(10) & 0x80 != 0 {
            continue;
        }
        let mut data = sample();
        if cmos(10) & 0x80 != 0 || data != sample() {
            continue;
        }
        let mode = data[6];
        let pm = data[2] & 0x80 != 0;
        data[2] &= 0x7f;
        if mode & 4 == 0 {
            for field in &mut data[..6] {
                *field = (*field >> 4) * 10 + (*field & 15);
            }
        }
        let [sec, min, mut hour, day, month, year, _] = data.map(u64::from);
        if mode & 2 == 0 {
            hour = hour % 12 + if pm { 12 } else { 0 };
        }
        if year > 99 || !(1..=12).contains(&month) || day == 0 || hour > 23 || min > 59 || sec > 59
        {
            break;
        }
        // 2000 through 2099 include no non-leap century.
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
        if day > months[month as usize - 1] {
            break;
        }
        let days = 10957
            + year * 365
            + year.div_ceil(4)
            + months[..month as usize - 1].iter().sum::<u64>()
            + day
            - 1;
        return Ok((((days * 24 + hour) * 60 + min) * 60 + sec) * 1_000_000_000);
    }
    Err("invalid CMOS clock")
}

pub fn initialize(boot: &BootInfo<'_>) -> Result<(), &'static str> {
    if core::arch::x86_64::__cpuid(1).ecx & (1 << 30) == 0 {
        return Err("RDRAND unavailable");
    }
    let mut seed = [0u8; 32];
    for chunk in seed.as_chunks_mut::<8>().0 {
        let mut word = 0;
        // SAFETY: CPUID reports RDRAND. CF must indicate success.
        if !(0..10).any(|_| unsafe { core::arch::x86_64::_rdrand64_step(&mut word) } == 1) {
            return Err("RDRAND unavailable");
        }
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    let hw = crate::hardware::inventory();
    let epoch = if hw.epoch_ns != 0 {
        hw.epoch_ns
    } else if hw.cmos {
        rtc()?
    } else {
        return Err("no firmware clock");
    };
    if let Some(x) = hw.rng_msix {
        let d = hw.devices[2].as_ref().ok_or("missing PCI RNG")?;
        rng::probe(boot, d, &x.into())?;
        crate::platform::log(format_args!(
            "GLENDA:MSIX rng bdf={:#x} vector={} irq completion reset",
            d.bdf,
            rng::VECTOR
        ));
    }
    SOURCE.call_once(|| Clock {
        epoch,
        sample: ticks(),
        scale: boot.clock_scale(),
        rng: Mutex::new(ChaCha20Rng::from_seed(seed)),
    });
    Ok(())
}

pub fn wall_ns() -> u64 {
    SOURCE.get().map_or(0, |s| {
        s.epoch
            .saturating_add(s.scale.nanos(ticks().wrapping_sub(s.sample)))
    })
}

pub fn random(dst: &mut [u8]) -> Result<(), i64> {
    SOURCE.get().ok_or(-11)?.rng.lock().fill_bytes(dst);
    Ok(())
}
