//! Opt-in, boot-only MSI-X exercise for the authorized modern PCI RNG.
//! Queue zero and the pinned DMA page are private to the BSP. The normal
//! RDRAND path does not rely on this probe or the presence of a PCI RNG.
use crate::hardware::msix::{Resources, read, write};
use core::{
    arch::{asm, global_asm},
    sync::atomic::{AtomicBool, Ordering},
};
use glenda_boot_options::hardware::Device;
use glenda_core::boot::{BootInfo, IMAGE};
use glenda_interrupt::msix::{Message, Route};

type Result<T> = core::result::Result<T, &'static str>;

// Allocated in the kernel IDT, independent of firmware PCI Interrupt Line.
pub(crate) const VECTOR: u8 = 0xe1;
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
#[repr(C, align(4096))]
struct Page([u8; 4096]);
static mut PAGE: Page = Page([0; 4096]);

// This gate runs only on the BSP while CPL0 owns the CPU. It needs no
// stack, general registers, GS or SIMD. The owner performs EOI immediately
// after IRET and before reenabling interrupts.
global_asm!(
 ".pushsection .text",
 ".global glenda_rng_vector",
 ".hidden glenda_rng_vector",
 "glenda_rng_vector:",
 "mov byte ptr [rip + {flag}], 1",
 "iretq",
 ".popsection",
 flag=sym INTERRUPTED,
);
unsafe extern "C" {
    pub(crate) fn glenda_rng_vector();
}

fn wait(hz: u64, mut ready: impl FnMut() -> bool) -> Result<()> {
    let start = crate::machine::ticks();
    while !ready() {
        if crate::machine::ticks().wrapping_sub(start) > hz.saturating_mul(2) {
            return Err("MSI-X RNG timeout");
        }
        core::hint::spin_loop()
    }
    Ok(())
}
fn reset(common: u64, hz: u64) -> Result<()> {
    write(common + 20, 0u8);
    wait(hz, || read::<u8>(common + 20) == 0)
}

fn transfer(
    boot: &BootInfo<'_>,
    dev: &Device,
    r: &Resources,
    msg: Message,
    pa: u64,
    va: u64,
) -> Result<()> {
    let hz = boot.clock_hz();
    let c = dev.regions[0].va;
    write(c + 20, 1u8);
    write(c + 20, 3u8);
    write(c, 1u32);
    if read::<u32>(c + 4) & 1 == 0 {
        return Err("missing VirtIO VERSION_1");
    }
    for word in 0..=1u32 {
        write(c + 8, word);
        write(c + 12, word)
    }
    write(c + 20, 11u8);
    if read::<u8>(c + 20) != 11 {
        return Err("RNG feature negotiation");
    }
    write(c + 22, 0u16);
    if read::<u16>(c + 24) < 8 || read::<u16>(c + 28) != 0 {
        return Err("RNG queue unavailable");
    }
    let offset = u64::from(read::<u16>(c + 30)) * u64::from(dev.multiplier);
    let notify = dev.regions[1];
    if offset + 2 > notify.bytes || offset & 1 != 0 {
        return Err("RNG doorbell outside grant");
    }
    write(c + 24, 8u16);
    for (reg, addr) in [(32, pa), (40, pa + 128), (48, pa + 192)] {
        write(c + reg, addr as u32);
        write(c + reg + 4, (addr >> 32) as u32);
    }
    let mut route = Route::prepare(r, &r.cap, 0, msg)?;
    let result = (|| {
        write(c + 26, 0u16);
        route.unmask(read(c + 26))?;
        write(c + 28, 1u16);
        write(c + 20, 15u8);
        write(va, pa + 320);
        write(va + 8, 32u32);
        write(va + 12, 2u16);
        // SAFETY: Coherent x86 queue. Publish the descriptor before the
        // available index, then the index before ringing the doorbell.
        unsafe { asm!("mfence", options(nostack)) }
        write(va + 130, 1u16);
        unsafe { asm!("mfence", options(nostack)) }
        write(notify.va + offset, 0u16);
        wait(hz, || {
            // SAFETY: The APIC budget was retired and the BSP IDT gate
            // is installed. The STI shadow extends through NOP.
            unsafe { asm!("sti", "nop", "cli") }
            INTERRUPTED.load(Ordering::Acquire)
        })?;
        eoi();
        wait(hz, || read::<u16>(va + 194) != 0)?;
        // SAFETY: Order the observed used index before its descriptor.
        unsafe { asm!("lfence", options(nostack)) }
        if read::<u16>(va + 194) != 1
            || read::<u32>(va + 196) != 0
            || !(1..=32).contains(&read::<u32>(va + 200))
        {
            return Err("invalid MSI-X RNG completion");
        }
        Ok(())
    })();
    let masked = route.mask();
    let stopped = reset(c, hz);
    if stopped.is_err() || masked.is_err() {
        // Preserve the page and do not restore the vector table while the
        // device might still access it. The caller must abort this boot.
        core::mem::forget(route);
        return Err("RNG interrupt retirement failed");
    }
    drop(route);
    result
}

fn eoi() {
    // SAFETY: CPL0. APIC setup has verified the enabled local APIC mode
    // and mapped the uncached window when using xAPIC.
    unsafe {
        let flags: u32;
        asm!("rdmsr",in("ecx")0x1bu32,out("eax")flags,out("edx")_,options(nostack));
        if flags & 0x400 != 0 {
            asm!("wrmsr",in("ecx")0x80bu32,in("eax")0u32,in("edx")0u32,options(nostack))
        } else {
            write(crate::machine::APIC + 0xb0, 0u32)
        }
    }
}

pub(crate) fn probe(boot: &BootInfo<'_>, dev: &Device, r: &Resources) -> Result<()> {
    if STARTED.swap(true, Ordering::AcqRel) {
        return Err("duplicate RNG probe");
    }
    r.verify(boot, dev, 4)?;
    let bsp = boot.boot_cpu();
    let mut ids = [0; glenda_core::boot::MAX_CPUS];
    for (id, c) in ids.iter_mut().zip(boot.cpus()) {
        *id = c.hwid
    }
    let flags: u64;
    let apic: u32;
    // SAFETY: CPL0 reads the active APIC mode and checks the IRQ mask.
    unsafe {
        asm!("pushfq","pop {}",out(reg)flags);
        asm!("rdmsr",in("ecx")0x1bu32,out("eax")apic,out("edx")_,options(nostack));
    }
    if flags & 512 != 0 || apic & 0x900 != 0x900 {
        return Err("RNG probe outside masked BSP");
    }
    let current = if apic & 0x400 != 0 {
        let id: u32;
        // SAFETY: x2APIC mode was checked above.
        unsafe { asm!("rdmsr",in("ecx")0x802u32,out("eax")id,out("edx")_,options(nostack)) }
        id
    } else {
        read::<u32>(crate::machine::APIC + 0x20) >> 24
    };
    if u64::from(current) != bsp {
        return Err("RNG APIC destination mismatch");
    }
    let msg = Message::physical_cpu(&ids[..boot.cpu_count() as usize], bsp, VECTOR)?;
    let va = (&raw mut PAGE) as u64;
    let m = boot
        .memory()
        .find(|m| m.kind == IMAGE && m.flags == 3 && m.va <= va && va + 4096 <= m.va + m.bytes)
        .ok_or("RNG page mapping")?;
    let pa = m.pa + (va - m.va);
    let c = dev.regions[0].va;
    reset(c, boot.clock_hz())?;
    let result = transfer(boot, dev, r, msg, pa, va);
    reset(c, boot.clock_hz())?;
    // SAFETY: The confirmed device reset relinquished this pinned page.
    for i in 0..4 {
        write(va + 320 + i * 8, 0u64)
    }
    result
}
