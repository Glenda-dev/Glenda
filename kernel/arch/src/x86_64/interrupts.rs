//! Single-CPU privilege transitions. IF is enabled only with a live timer.
use super::{AtomicU64, BootInfo, Ordering, asm, control, output, ticks, translation};
use core::{ptr::addr_of_mut, sync::atomic::AtomicBool};

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}
static mut GDT: [u64; 7] = [
    0,
    0x00af9a000000ffff,
    0x00cf92000000ffff,
    0x00cff2000000ffff,
    0x00affa000000ffff,
    0,
    0,
];
static mut IDT: [u128; 256] = [0; 256];
#[unsafe(no_mangle)]
static mut glenda_tss: [u8; 104] = [0; 104];

unsafe extern "C" {
    static glenda_vectors: [u64; 33];
    fn glenda_syscall();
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
pub(super) fn init() -> bool {
    let features = core::arch::x86_64::__cpuid(1).ecx;
    let efer = read(0xc0000080);
    if features & 0x14000000 != 0x14000000 || efer & 0xc00 != 0xc00 {
        return false;
    }
    let gdt = Pointer {
        limit: 55,
        base: addr_of_mut!(GDT) as u64,
    };
    let idt = Pointer {
        limit: 4095,
        base: addr_of_mut!(IDT) as u64,
    };
    let tss = addr_of_mut!(glenda_tss) as u64;
    // SAFETY: The BSP is the sole CPU and IF is clear. The GDT, IDT
    // and TSS are pinned at the same addresses in every address space.
    unsafe {
        glenda_tss[102] = 104;
        GDT[5] = 103 | ((tss & 0xffffff) << 16) | 0x890000000000 | ((tss & 0xff000000) << 32);
        GDT[6] = tss >> 32;
        for (i, &entry) in glenda_vectors.iter().enumerate() {
            let e = entry as u128;
            IDT[i] = (e & 65535) | 0x8e0000080000 | ((e & !65535) << 32);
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
    write(0xc0000081, (0x13 << 48) | (8 << 32));
    write(0xc0000082, glenda_syscall as *const () as u64);
    write(0xc0000084, 0xffffffff);
    write(0xc0000080, efer | 1);
    true
}

pub const TIMER_CAUSE: u64 = 32;
static HZ: AtomicU64 = AtomicU64::new(0);
static BUDGET: AtomicBool = AtomicBool::new(false);
static DEADLINE: AtomicU64 = AtomicU64::new(0);
pub fn setup_timer(boot: &BootInfo<'_>) -> Result<(), &'static str> {
    HZ.store(boot.clock_hz(), Ordering::Relaxed);
    // Use the BSP's legacy interrupt path. No AP startup or I/O APIC users.
    let base = read(0x1b);
    if base & 0x400 != 0 {
        return Err("x2apic active");
    }
    write(0x1b, base & !0x800);
    for (a, b) in [
        (0x20, 0x11),
        (0xa0, 0x11),
        (0x21, 32),
        (0xa1, 40),
        (0x21, 4),
        (0xa1, 2),
        (0x21, 1),
        (0xa1, 1),
        (0x21, 255),
        (0xa1, 255),
    ] {
        output(a, b)
    }
    Ok(())
}
pub fn arm_timer(deadline: u64) -> Result<(), &'static str> {
    let hz = HZ.load(Ordering::Relaxed);
    let count = (u128::from(deadline.saturating_sub(ticks())) * 1193182)
        .div_ceil(hz.into())
        .clamp(2, 65535) as u16;
    DEADLINE.store(deadline, Ordering::Relaxed);
    output(0x43, 0x30);
    output(0x40, count as u8);
    output(0x40, (count >> 8) as u8);
    output(0x21, 254);
    Ok(())
}
pub fn stop_timer() -> Result<(), &'static str> {
    output(0x21, 255);
    DEADLINE.store(0, Ordering::Relaxed);
    Ok(())
}
pub fn acknowledge_timer() -> Result<(), &'static str> {
    let deadline = DEADLINE.load(Ordering::Relaxed);
    stop_timer()?;
    output(0x20, 32);
    if BUDGET.load(Ordering::Relaxed) {
        while ticks() < deadline {
            core::hint::spin_loop()
        }
    }
    Ok(())
}
pub fn wait_until_timer(deadline: u64) -> Result<(), &'static str> {
    while ticks() < deadline {
        arm_timer(deadline)?;
        // SAFETY: IRQ0 is the only enabled source, no lost wake between STI and HLT.
        unsafe { asm!("sti", "hlt", "cli") }
    }
    stop_timer()
}
pub fn enable_preemption() {
    BUDGET.store(true, Ordering::Relaxed);
    // SAFETY: Timer handler and budget are installed.
    unsafe { asm!("sti") }
}
pub fn disable_preemption() {
    // SAFETY: Kernel callers own interrupt state.
    unsafe { asm!("cli") }
    BUDGET.store(false, Ordering::Relaxed)
}
#[unsafe(no_mangle)]
extern "C" fn glenda_x86_irq() {
    if BUDGET.load(Ordering::Relaxed) {
        crate::preempt::glenda_budget_irq()
    } else {
        let _ = acknowledge_timer();
    }
}
