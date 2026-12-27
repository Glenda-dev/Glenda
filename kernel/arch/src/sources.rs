//! Boot CPU sources selected from the validated device inventory. Only the RTC
//! sample and a seeded generator survive retirement of the boot mappings.

use crate::{machine, paging::PAGE};
use core::arch::asm;
use glenda_boot_options::hardware::{Device, GOLDFISH, MMIO, PCI, PL031};
use glenda_core::boot::{BootInfo, IMAGE};
use rand_chacha::{
    ChaCha20Rng,
    rand_core::{RngCore, SeedableRng},
};
use spin::{Mutex, Once};

const SECOND: u64 = 1_000_000_000;
mod pci;
#[cfg(target_arch = "riscv64")]
use machine::plic as interrupts;
#[cfg(target_arch = "aarch64")]
use machine::spi as interrupts;

struct Sources {
    epoch: u64,
    ticks: u64,
    scale: glenda_core::clock::ClockScale,
    generator: Mutex<ChaCha20Rng>,
}

static SOURCES: Once<Result<Sources, &'static str>> = Once::new();

/// Call while boot mappings are live, before starting other CPUs. A failed
/// reset leaves the DMA page pinned and prevents subsequent initialization.
pub fn initialize(boot: &BootInfo<'_>) -> Result<(), &'static str> {
    SOURCES
        .call_once(|| start(boot))
        .as_ref()
        .map(|_| ())
        .map_err(|&e| e)
}

pub fn random(dest: &mut [u8]) -> Result<(), i64> {
    let Some(Ok(sources)) = SOURCES.get() else {
        return Err(-11);
    };
    sources.generator.lock().fill_bytes(dest);
    Ok(())
}

/// UTC nanoseconds since 1970. Zero indicates an uninitialized clock.
pub fn wall_ns() -> u64 {
    let Some(Ok(s)) = SOURCES.get() else {
        return 0;
    };
    let delta = machine::ticks().wrapping_sub(s.ticks);
    s.epoch.saturating_add(s.scale.nanos(delta))
}

fn start(boot: &BootInfo<'_>) -> Result<Sources, &'static str> {
    let hw = crate::hardware::inventory();
    let rtc = hw.rtc.va as *const u32;
    // SAFETY: The kernel checked the RTC's size and the read-only GBI1
    // mapping. Goldfish latches the high word when the low word is read.
    let epoch = match hw.rtc_kind {
        PL031 => unsafe { u64::from(rtc.read_volatile()) * SECOND },
        GOLDFISH => unsafe {
            let lo = u64::from(rtc.read_volatile());
            barrier();
            lo | u64::from(rtc.add(1).read_volatile()) << 32
        },
        _ => hw.epoch_ns,
    };
    let ticks = machine::ticks();
    if !(946_684_800 * SECOND..=u32::MAX as u64 * SECOND).contains(&epoch) {
        return Err("invalid RTC sample");
    }
    let hz = boot.clock_hz();
    let generator = Entropy::new(boot)?.seed(hz)?;
    Ok(Sources {
        epoch,
        ticks,
        scale: boot.clock_scale(),
        generator: Mutex::new(generator),
    })
}

fn barrier() {
    // SAFETY: Order normal coherent RAM and device accesses on the boot CPU.
    unsafe {
        #[cfg(target_arch = "loongarch64")]
        asm!("dbar 0", options(nostack));
        #[cfg(target_arch = "riscv64")]
        asm!("fence iorw, iorw", options(nostack));
        #[cfg(target_arch = "aarch64")]
        asm!("dmb sy", options(nostack));
    }
}

// One split queue of eight slots. The driver has at most one outstanding
// request and reuses descriptor zero after each checked completion.
#[repr(C, align(4096))]
struct Dma([u8; 4096]);
static mut DMA: Dma = Dma([0; 4096]);
const AVAIL: usize = 128;
const USED: usize = 192;
const BUFFER: usize = 320;
struct Entropy {
    page: *mut u8,
    pa: u64,
    device: &'static Device,
    #[cfg(any(target_arch = "riscv64", target_arch = "aarch64"))]
    hart: u64,
}

impl Entropy {
    fn new(boot: &BootInfo<'_>) -> Result<Self, &'static str> {
        let page = (&raw mut DMA).cast::<u8>();
        let va = page as u64;
        let r = boot
            .memory()
            .find(|r| r.kind == IMAGE && r.flags == 3 && r.va <= va && va + PAGE <= r.va + r.bytes)
            .ok_or("entropy DMA mapping")?;
        let dev = Self {
            page,
            pa: r.pa + (va - r.va),
            device: crate::hardware::device(2).ok_or("missing entropy device")?,
            #[cfg(any(target_arch = "riscv64", target_arch = "aarch64"))]
            hart: boot.boot_cpu(),
        };
        if dev.device.transport == MMIO
            && (dev.read(0) != 0x7472_6976 || dev.read(4) != 2 || dev.read(8) != 4)
        {
            return Err("missing modern virtio-rng");
        }
        Ok(dev)
    }

    fn read(&self, offset: usize) -> u32 {
        if self.device.transport == PCI {
            return pci::read(self.device, offset);
        }
        // SAFETY: All offsets are naturally aligned within the MMIO view.
        unsafe { ((self.device.regions[0].va as usize + offset) as *const u32).read_volatile() }
    }

    fn write(&self, offset: usize, value: u32) {
        if self.device.transport == PCI {
            pci::write(self.device, offset, value);
        } else {
            // SAFETY: Only the boot CPU owns this device until reset.
            unsafe {
                ((self.device.regions[0].va as usize + offset) as *mut u32).write_volatile(value)
            };
        }
        barrier();
    }

    fn wait(&self, hz: u64, ready: impl Fn() -> bool) -> Result<(), &'static str> {
        let start = machine::ticks();
        while !ready() {
            if machine::ticks().wrapping_sub(start) >= hz.saturating_mul(2) {
                return Err("virtio-rng timeout");
            }
            core::hint::spin_loop();
        }
        barrier();
        Ok(())
    }

    fn reset(&self, hz: u64) -> Result<(), &'static str> {
        self.write(0x70, 0);
        self.wait(hz, || self.read(0x70) == 0)
    }

    fn seed(self, hz: u64) -> Result<ChaCha20Rng, &'static str> {
        self.reset(hz)?;
        let result = self.request(hz);
        self.reset(hz)?;
        result?;
        // SAFETY: Completion covers all 32 bytes and reset has relinquished
        // DMA ownership. This isolated buffer remains reserved until shutdown.
        let mut seed = unsafe { self.page.add(BUFFER).cast::<[u8; 32]>().read_volatile() };
        // SAFETY: Same exclusive ownership. Erase the original DMA bytes.
        unsafe {
            self.page
                .add(BUFFER)
                .cast::<[u8; 32]>()
                .write_volatile([0; 32])
        };
        if seed.iter().all(|&x| x == 0) {
            return Err("empty entropy");
        }
        let generator = ChaCha20Rng::from_seed(seed);
        // SAFETY: This local copy is exclusively owned and no longer needed.
        unsafe { (&raw mut seed).write_volatile([0; 32]) };
        Ok(generator)
    }

    fn request(&self, hz: u64) -> Result<(), &'static str> {
        self.write(0x70, 1);
        self.write(0x70, 3);
        self.write(0x14, 1);
        if self.read(0x10) & 1 == 0 {
            return Err("virtio-rng version");
        }
        // Negotiate VERSION_1 only. The fixture has an untranslated bus.
        for word in 0..=1 {
            self.write(0x24, word);
            self.write(0x20, word);
        }
        self.write(0x70, 11);
        if self.read(0x70) != 11 {
            return Err("virtio-rng feature negotiation");
        }
        self.write(0x30, 0);
        if self.read(0x34) < 8 || self.read(0x44) != 0 {
            return Err("virtio-rng queue");
        }
        self.write(0x38, 8);
        for (reg, offset) in [(0x80, 0), (0x90, AVAIL), (0xa0, USED)] {
            let addr = self.pa + offset as u64;
            self.write(reg, addr as u32);
            self.write(reg + 4, (addr >> 32) as u32);
        }
        self.write(0x44, 1);
        #[cfg(any(target_arch = "riscv64", target_arch = "aarch64"))]
        let mut irq = interrupts::install(crate::hardware::inventory(), self.hart)?;
        self.write(0x70, 15);
        let mut filled = 0;
        let mut index = 0u16;
        while filled < 32 {
            // SAFETY: The queue was zero-initialized in BSS. Every available
            // ring entry references descriptor zero, currently driver-owned.
            // All offsets are aligned and confined to this pinned page.
            unsafe {
                self.page
                    .cast::<u64>()
                    .write_volatile(self.pa + BUFFER as u64 + filled as u64);
                self.page.add(8).cast::<u32>().write_volatile(32 - filled);
                self.page.add(12).cast::<u16>().write_volatile(2);
                barrier();
                self.page
                    .add(AVAIL + 2)
                    .cast::<u16>()
                    .write_volatile(index + 1);
            }
            barrier();
            self.write(0x50, 0);
            self.wait(hz, || {
                // SAFETY: Poll the aligned device-owned used index only.
                unsafe { self.page.add(USED + 2).cast::<u16>().read_volatile() != index }
            })?;
            #[cfg(any(target_arch = "riscv64", target_arch = "aarch64"))]
            if let Some(route) = irq.as_mut()
                && route.receive(hz)?
            {
                #[cfg(target_arch = "aarch64")]
                let name = "GICv3";
                #[cfg(target_arch = "riscv64")]
                let name = "PLIC";
                crate::platform::status(
                    "IRQ",
                    format_args!(
                        "{name}  |  virtio-rng on line {} acknowledged",
                        self.device.irq
                    ),
                );
                crate::platform::detail(format_args!(
                    "GLENDA:IRQ virtio-rng irq={} vector claim ack complete",
                    self.device.irq
                ));
            }
            let slot = USED + 4 + 8 * (index as usize % 8);
            // SAFETY: The acquire barrier in wait precedes these reads of
            // the published used entry. Its location is independent of DMA.
            let (next, id, len) = unsafe {
                (
                    self.page.add(USED + 2).cast::<u16>().read_volatile(),
                    self.page.add(slot).cast::<u32>().read_volatile(),
                    self.page.add(slot + 4).cast::<u32>().read_volatile(),
                )
            };
            if next != index + 1 || id != 0 || len == 0 || len > 32 - filled {
                return Err("invalid virtio-rng completion");
            }
            index = next;
            filled += len;
        }
        #[cfg(target_arch = "riscv64")]
        if let Some(route) = irq {
            route.retire()?;
        }
        Ok(())
    }
}
