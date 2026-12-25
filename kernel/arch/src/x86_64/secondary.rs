//! Q35 diagnostic APs have private supervisor stacks and descriptor tables.
//! No user entry, interrupt budget, scheduler context or firmware callbacks.
use super::{activate, control, interrupts, root, ticks, translation};
use crate::paging::{PAGE, Tables};
use core::{
    arch::{asm, global_asm},
    sync::atomic::{AtomicU64, Ordering},
};
use glenda_core::boot::{BOOT_TABLES, BootInfo};

global_asm!(include_str!("secondary.S"));

const ALIAS: u64 = 0xffff_ffff_e1c3_0000;
#[unsafe(no_mangle)]
static glenda_ap_slot: AtomicU64 = AtomicU64::new(0);
static CLEAN: AtomicU64 = AtomicU64::new(0);
static CLEAN_VA: AtomicU64 = AtomicU64::new(0);
unsafe extern "C" {
    fn glenda_secondary();
    fn glenda_reset_end();
    fn glenda_secondary_high();
    fn glenda_ap_fault();
}

pub fn prepare_ap(boot: BootInfo<'_>, tables: &mut Tables, temp: u64) -> Result<u64, &'static str> {
    let region = boot
        .memory()
        .find(|r| {
            r.kind == BOOT_TABLES
                && r.va == ALIAS
                && r.flags == 3
                && r.attr == 0
                && r.bytes == 2 * PAGE
                && (PAGE..=0x9e000).contains(&r.pa)
        })
        .ok_or("missing SIPI window")?;
    let entry = region.pa;
    if (entry..entry + 2 * PAGE).contains(&root())
        || boot
            .cpus()
            .any(|cpu| cpu.local_bytes < 2 * PAGE || cpu.local % PAGE != 0)
        || boot.cpus().next().is_none_or(|cpu| cpu.flags != 3)
    {
        return Err("invalid SIPI layout");
    }
    for addr in [entry, entry + PAGE, ALIAS, ALIAS + PAGE] {
        if tables
            .lookup(tables.root, addr)
            .map_err(|_| "SIPI lookup")?
            .0
            != 0
        {
            return Err("SIPI mapping in final root");
        }
    }
    tables.map(temp, entry, entry, PAGE, 5, 0)?;
    // CR3 before IA-32e accepts only 32 bits. Copy the temporary PML4,
    // keeping all lower levels and the final CR3 in the normal CorePool.
    let pml4 = tables.page_va(temp)?;
    let start = glenda_secondary as *const () as usize;
    let len = (glenda_reset_end as *const () as usize).wrapping_sub(start);
    if !(0x200..=0x800).contains(&len) {
        return Err("AP reset stub length");
    }
    let descriptor = [
        31 | ((entry + 0x820) << 16), // GDTR
        (24 << 32) | (entry + 0x100), // protected mode
        (8 << 32) | (entry + 0x200),  // 64-bit mode
        glenda_secondary_high as *const () as u64,
        0,
        0x00af9b000000ffff,
        0x00cf93000000ffff,
        0x00cf9b000000ffff,
    ];
    // SAFETY: The checked loader-only RW/NX mapping is exclusively owned
    // until switching to the final root. No CPU runs the temporary root yet.
    unsafe {
        core::ptr::copy_nonoverlapping(start as *const u8, ALIAS as *mut u8, len);
        ((ALIAS + 0x800) as *mut [u64; 8]).write(descriptor);
        core::ptr::copy_nonoverlapping(pml4 as *const u8, (ALIAS + PAGE) as *mut u8, PAGE as usize);
        // The only active RX identity path will be the low PML4 copy.
        (pml4 as *mut u64).write_volatile(0);
    }
    let clean = tables.private_root()?;
    tables.map(clean, entry, entry, 2 * PAGE, 3, 0)?;
    CLEAN_VA.store(tables.page_va(clean)?, Ordering::Relaxed);
    CLEAN.store(clean, Ordering::Release);
    Ok(entry)
}

pub fn start_cpu(id: u64, entry: u64, local: u64, bsp: u64, hz: u64) -> i64 {
    if glenda_ap_slot
        .compare_exchange(0, local, Ordering::Release, Ordering::Relaxed)
        .is_err()
    {
        return -16;
    }
    interrupts::startup(id, entry >> 12, bsp, hz)
}

/// Called only after every AP has acknowledged its private GDT and final CR3.
pub fn retire_ap(entry: u64, final_root: u64) -> bool {
    let clean = CLEAN.swap(0, Ordering::AcqRel);
    let slot = CLEAN_VA.swap(0, Ordering::Relaxed) as *mut u64;
    if slot.is_null()
        || clean == 0
        || root() != final_root
        || glenda_ap_slot.load(Ordering::Acquire) != 0
    {
        return false;
    }
    activate(clean, 0);
    // SAFETY: Only this temporary root maps the two retired pages writable.
    // They remain reserved, outside all FreeRAM and service grants.
    let wiped = unsafe {
        (entry as *mut u8).write_bytes(0, (2 * PAGE) as usize);
        (entry..entry + 2 * PAGE)
            .step_by(8)
            .all(|pa| (pa as *const u64).read_volatile() == 0)
    };
    activate(final_root, 0);
    // SAFETY: The cleanup PML4 is inactive and reserved in the CorePool.
    // Disconnect its private lower half without modifying shared high entries.
    unsafe { slot.write_volatile(0) };
    wiped && root() == final_root
}

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

#[unsafe(no_mangle)]
extern "C" fn glenda_ap_main(local: u64) -> ! {
    let tss = local + 128;
    let gdt = Pointer {
        limit: 39,
        base: local + 64,
    };
    let idt = Pointer {
        limit: 4095,
        base: local + PAGE,
    };
    let gate = glenda_ap_fault as *const () as u128;
    let gate = (gate & 65535) | 0x8e0000080000 | ((gate & !65535) << 32);
    let index;
    // SAFETY: A single AP claimed this GBI-checked, exclusive local area.
    // Bytes 0..64 contain its context. Exceptions park until the BSP timeout.
    unsafe {
        index = ((local + 32) as *const u64).read() as usize;
        (tss as *mut u8).write_bytes(0, 104);
        ((tss + 102) as *mut u16).write(104);
        (gdt.base as *mut [u64; 5]).write([
            0,
            0x00af9b000000ffff,
            0x00cf93000000ffff,
            103 | ((tss & 0xffffff) << 16) | 0x890000000000 | ((tss & 0xff000000) << 32),
            tss >> 32,
        ]);
        (idt.base as *mut [u128; 256]).write([gate; 256]);
        asm!("lgdt [{gdt}]","lidt [{idt}]","mov ax,24","ltr ax",gdt=in(reg)&gdt,idt=in(reg)&idt,out("rax")_);
    }
    let start = ticks();
    let Some(hwid) = interrupts::secondary_id() else {
        super::park()
    };
    if control() & 0x80010001 != 0x80010001 || translation() & 0x211a0 != 0x20 || ticks() <= start {
        super::park();
    }
    crate::smp::glenda_secondary_main(index, hwid)
}
