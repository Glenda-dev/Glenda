//! Per-CPU privilege transitions. IF is enabled only with a live timer.
use super::{AtomicU64, BootInfo, Ordering, asm, control, output, ticks, translation};
use core::{ptr::addr_of_mut, sync::atomic::AtomicBool};

use glenda_core::boot::MAX_CPUS;

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

// GS always points here in the kernel. While executing a user task the
// trusted pointer is parked in IA32_KERNEL_GS_BASE, inaccessible to ring 3.
// Offset 4 in each architectural TSS is the unaligned RSP0 used by hardware.
#[repr(C, align(64))]
struct Local {
    index: usize,
    kernel_cr3: u64,
    user_sp: u64,
    tss: [u8; 104],
    gdt: [u64; 7],
}
pub(crate) const KERNEL_CR3: usize = core::mem::offset_of!(Local, kernel_cr3);
pub(crate) const USER_SYSCALL_SP: usize = core::mem::offset_of!(Local, user_sp);
pub(crate) const RSP0: usize = core::mem::offset_of!(Local, tss) + 4;

static mut LOCALS: [Local; MAX_CPUS] = [const {
    Local {
        index: 0,
        kernel_cr3: 0,
        user_sp: 0,
        tss: [0; 104],
        gdt: [0; 7],
    }
}; MAX_CPUS];
// Initialized once by the BSP before SIPI. All processors share the same gates.
static mut IDT: [u128; 256] = [0; 256];

fn index() -> usize {
    let i;
    // SAFETY: Called after CPU setup and only on the kernel side of SWAPGS.
    unsafe {
        asm!("mov {}, gs:[0]", out(reg)i, options(nostack, readonly, preserves_flags));
    }
    i
}

unsafe extern "C" {
    static glenda_vectors: [u64; 34];
    fn glenda_syscall();
    fn glenda_spurious();
}
fn read(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: Only architectural MSRs available on the selected CPU.
    unsafe { asm!("rdmsr",in("ecx")msr,out("eax")lo,out("edx")hi) }
    (hi as u64) << 32 | lo as u64
}
fn write(msr: u32, value: u64) {
    // SAFETY: CPL0 initializes checked architectural registers.
    unsafe { asm!("wrmsr",in("ecx")msr,in("eax")value as u32,in("edx")(value>>32) as u32) }
}
pub(super) fn init(cpu: usize, bsp: bool) -> bool {
    if cpu >= MAX_CPUS {
        return false;
    }
    let features = core::arch::x86_64::__cpuid(1).ecx;
    let efer = read(0xc0000080);
    if features & 0x14000000 != 0x14000000 || efer & 0xc00 != 0xc00 {
        return false;
    }
    // SAFETY: The parsed CPU table uniquely assigns each index. Only its
    // owner initializes these slots, before the first ring-three transition.
    let local = unsafe { &mut *addr_of_mut!(LOCALS[cpu]) };
    local.index = cpu;
    local.tss[102] = 104;
    let tss = local.tss.as_ptr() as u64;
    local.gdt = [
        0,
        0x00af9a000000ffff,
        0x00cf92000000ffff,
        0x00cff2000000ffff,
        0x00affa000000ffff,
        103 | ((tss & 0xffffff) << 16) | 0x890000000000 | ((tss & 0xff000000) << 32),
        tss >> 32,
    ];
    let gdt = Pointer {
        limit: 55,
        base: local.gdt.as_ptr() as u64,
    };
    let idt = Pointer {
        limit: 4095,
        base: addr_of_mut!(IDT) as u64,
    };
    let kernel_gs = local as *mut Local as u64;
    // SAFETY: IF is clear. The GDT, IDT and TSS are pinned at the same
    // addresses in every address space. The BSP publishes IDT before SIPI.
    unsafe {
        if bsp {
            for (i, &entry) in glenda_vectors.iter().enumerate() {
                let e = entry as u128;
                IDT[i] = (e & 65535) | 0x8e0000080000 | ((e & !65535) << 32);
            }
            if crate::hardware::inventory().rng_msix.is_some() {
                use crate::sources::rng::{VECTOR, glenda_rng_vector};
                let e = glenda_rng_vector as *const () as u128;
                IDT[VECTOR as usize] = (e & 65535) | 0x8e0000080000 | ((e & !65535) << 32);
            }
            if crate::hardware::inventory().block_msix.is_some() {
                use super::block_irq::{VECTOR, glenda_block_vector};
                let e = glenda_block_vector as *const () as u128;
                IDT[VECTOR as usize] = (e & 65535) | 0x8e0000080000 | ((e & !65535) << 32);
            }
            let e = glenda_spurious as *const () as u128;
            IDT[255] = (e & 65535) | 0x8e0000080000 | ((e & !65535) << 32);
        }
        asm!("lgdt [{gdt}]","push 8","lea rax,[rip+2f]","push rax","retfq",
            "2:","mov ax,16","mov ss,ax","mov ds,ax","mov es,ax",
            "xor eax,eax","mov fs,ax","mov gs,ax","mov ax,40","ltr ax","lidt [{idt}]",
            gdt=in(reg)&gdt,idt=in(reg)&idt,out("rax")_);
        let cr0 = (control() & !12) | 0x22;
        // Disable global translations and user writes to segment bases.
        let cr4 = (translation() & !0x30080) | 0x40600;
        asm!("mov cr0,{}","mov cr4,{}",in(reg)cr0,in(reg)cr4);
        asm!("xsetbv",in("ecx")0,in("eax")7,in("edx")0);
    }
    write(0xc0000101, kernel_gs);
    write(0xc0000102, 0);
    write(0xc0000081, (0x13 << 48) | (8 << 32));
    write(0xc0000082, glenda_syscall as *const () as u64);
    write(0xc0000084, 0xffffffff);
    write(0xc0000080, efer | 1);
    true
}

/// Each AP installs its own LAPIC budget only once it owns a scheduling permit.
pub fn init_user_cpu(cpu: usize, boot: &BootInfo<'_>) -> Result<(), &'static str> {
    if index() != cpu || !boot.cpus().nth(cpu).is_some_and(|c| c.flags == 2) {
        return Err("secondary user CPU");
    }
    apic::setup_secondary_timer(boot)
}

#[path = "apic.rs"]
mod apic;
pub use apic::*;
