//! Non-secure EL1h, 4 KiB translation and the AArch64 Invoke gateway.

#[path = "aarch64/block_irq.rs"]
pub(crate) mod block_irq;
#[path = "aarch64/spi.rs"]
pub(crate) mod spi;

use arm_gic::{
    IntId, InterruptGroup, UniqueMmioPointer,
    gicv3::{
        GicCpuInterface, GicV3,
        registers::{Gicd, GicrSgi},
    },
};
use arm_sysregs::el1::{
    accessors::{read_cntkctl_el1, write_cntkctl_el1},
    registers::CntkctlEl1,
};
use core::arch::{asm, global_asm};
use core::ptr::NonNull;
use glenda_core::{
    boot::BootInfo,
    invoke::{Reply, SELF, SPACE},
};

pub const MACHINE: u16 = 183;
pub const BITS: u8 = 48;
pub const TOP: u32 = 39;
pub const DIRECT: u64 = 0xffff_8000_0000_0000;

// SAFETY: The adapter enters in EL1h with the ABI stack aligned and all DAIF
// bits set. The register gateway saves x6, x7 and the volatile registers not
// included in the public calling convention, leaving the platform x18 intact.
global_asm!(
    r#"
.section .text.boot,"ax"
.globl _start
_start:
    adrp x9, glenda_aarch64_vectors_vector
    add x9, x9, :lo12:glenda_aarch64_vectors_vector
    msr vbar_el1, x9
    isb
    mov x4, sp
    b glenda_boot

.section .text.first,"ax"
.globl glenda_first
glenda_first:
    b glenda_first_main

.section .text,"ax"
.balign 2048
.globl glenda_aarch64_vectors_vector
.hidden glenda_aarch64_vectors_vector
glenda_aarch64_vectors_vector:
.rept 5
    b .Lfault
    .balign 128
.endr
    b .Lbudget_irq
    .balign 128
.rept 2
    b .Lfault
    .balign 128
.endr
    b glenda_aarch64_user_trap_vector
    .balign 128
    b glenda_aarch64_user_irq_vector
    .balign 128
.rept 6
    b .Lfault
    .balign 128
.endr
.Lfault:
    mrs x0, esr_el1
    mrs x1, elr_el1
    mrs x2, far_el1
    b glenda_fault

.Lbudget_irq:
    sub sp, sp, #176
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18
    str x\n, [sp, #8*\n]
    .endr
    str x30, [sp, #152]
    mrs x0, elr_el1
    mrs x1, spsr_el1
    stp x0, x1, [sp, #160]
    bl glenda_arm_local_irq
    ldp x0, x1, [sp, #160]
    msr elr_el1, x0
    msr spsr_el1, x1
    ldr x30, [sp, #152]
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18
    ldr x\n, [sp, #8*\n]
    .endr
    add sp, sp, #176
    eret

.globl glenda_invoke
glenda_invoke:
    sub sp, sp, #128
    stp x6, x7, [sp, #32]
    stp x9, x10, [sp, #48]
    stp x11, x12, [sp, #64]
    stp x13, x14, [sp, #80]
    stp x15, x17, [sp, #96]
    stp x18, x30, [sp, #112]
    mov x6, x8
    mov x7, sp
    bl glenda_dispatch
    ldp x0, x1, [sp]
    ldr x2, [sp, #16]
    ldp x6, x7, [sp, #32]
    ldp x9, x10, [sp, #48]
    ldp x11, x12, [sp, #64]
    ldp x13, x14, [sp, #80]
    ldp x15, x17, [sp, #96]
    ldp x18, x30, [sp, #112]
    add sp, sp, #128
    ret
"#
);

pub fn root() -> u64 {
    let value: u64;
    // SAFETY: The boot adapter provides EL1 access to the active root.
    unsafe {
        asm!("mrs {}, ttbr1_el1", out(reg) value, options(nostack, nomem));
    }
    value & 0x0000_ffff_ffff_f000
}
pub fn ticks() -> u64 {
    let value: u64;
    // SAFETY: The platform grants access to the physical count in EL1.
    unsafe {
        asm!("isb", "mrs {}, cntpct_el0", out(reg) value, options(nostack, nomem));
    }
    value
}
pub fn verify(boot: &BootInfo<'_>) -> bool {
    let (el, tcr, mair, id, hz, daif): (u64, u64, u64, u64, u64, u64);
    // SAFETY: Read-only register snapshots while the boot CPU is exclusive.
    unsafe {
        asm!("mrs {}, CurrentEL", "mrs {}, tcr_el1", "mrs {}, mair_el1",
            "mrs {}, mpidr_el1", "mrs {}, cntfrq_el0", "mrs {}, daif",
            out(reg) el, out(reg) tcr, out(reg) mair, out(reg) id, out(reg) hz,
            out(reg) daif, options(nostack, nomem));
    }
    let host = if el == 8 {
        let hcr:u64;
        // SAFETY: The level check admits only a privileged EL2 read.
        unsafe { asm!("mrs {}, hcr_el2",out(reg) hcr,options(nostack,nomem)); }
        let vhe=(1u64<<34)|(1<<31)|(1<<27);
        hcr&vhe==vhe
    } else { el==4 };
    host
        && tcr & (1 << 22) == 0 // A1: ASID comes from TTBR0_EL1
        && tcr & 63 == 16
        && (tcr >> 16) & 63 == 16
        && mair & 0xffff == 0x04ff
        && id & 0x00ff_00ff_ffff == boot.boot_cpu()
        && hz == boot.clock_hz()
        && daif & 0x3c0 == 0x3c0
        && boot.pa_bits() <= 48
        && ticks() != 0
}

pub(crate) use crate::serial::put;

pub fn table(pa: u64) -> u64 {
    pa | 3
}
pub fn child(pte: u64) -> Option<u64> {
    (pte & 3 == 3).then_some(pte & 0x0000_ffff_ffff_f000)
}
pub fn leaf(pa: u64, flags: u32, attr: u16, block: bool) -> u64 {
    let perm = if flags & 2 == 0 { 1 << 7 } else { 0 };
    let memory = if attr == 2 { 1 << 2 } else { 3 << 8 };
    let (xn, perm) = if flags & crate::paging::USER != 0 {
        (
            (1 << 53) | if flags & 4 == 0 { 1 << 54 } else { 0 },
            perm | (1 << 6) | (1 << 11),
        )
    } else {
        ((1 << 54) | if flags & 4 == 0 { 1 << 53 } else { 0 }, perm)
    };
    pa | perm | memory | xn | (1 << 10) | if block { 1 } else { 3 }
}

// Only PAN-protected roots may remain cached under ASID 1. All user
// leaves are non-global (nG). No other CPU runs resident tasks.
const USER_ASID: u64 = 1 << 48;

pub fn retire_user(_: u64, low: u64) {
    let active: u64;
    // SAFETY: ASID 0 has already been detached and retired on trap exit.
    unsafe { asm!("mrs {}, ttbr0_el1", out(reg) active, options(nostack)) }
    if active == low {
        return;
    }
    // SAFETY: Install the empty root before invalidating the detached ASID.
    // This also covers non-leaf translations before table reclamation.
    unsafe {
        asm!("dsb ish", "msr ttbr0_el1, {}", "isb",
            "tlbi aside1, {}", "dsb ish", "isb",
            in(reg) low, in(reg) USER_ASID, options(nostack));
    }
}

pub fn publish_user(root: u64) {
    let (features, control): (u64, u64);
    // SAFETY: Publish all table stores before installing the detached root.
    unsafe {
        asm!("dsb ishst", "mrs {}, id_aa64mmfr1_el1", "mrs {}, sctlr_el1",
            out(reg) features, out(reg) control, options(nostack));
    }
    // Only leave a user root installed if PAN is supported and exceptions
    // set it automatically (SPAN=0). Otherwise tasks/aarch64.S switches
    // TTBR0 on every transition, keeping the empty low root in EL1.
    if (features >> 20) & 15 != 0 {
        const SPAN: u64 = 1 << 23;
        if control & SPAN != 0 {
            let checked: u64;
            // SAFETY: While the empty root is active, require exception
            // entry to set PAN. Preserve all unrelated control bits.
            unsafe {
                asm!("msr sctlr_el1, {}", "isb", "mrs {}, sctlr_el1",
                    in(reg) control & !SPAN, out(reg) checked, options(nostack));
            }
            if checked & SPAN != 0 {
                return;
            }
        }
        let pan: u64;
        // SAFETY: All user leaves have AP[1]=1 and PXN=1. PAN additionally
        // blocks EL1 data accesses. No resident code clears PAN.
        unsafe {
            asm!(".arch_extension pan", "msr pan, #1", "isb", "mrs {}, pan",
                out(reg) pan, options(nostack));
        }
        if pan & (1 << 22) == 0 {
            crate::platform::fail("resident PAN");
        }
        // SAFETY: PAN is active and TTBR1 retains every supervisor mapping.
        unsafe {
            asm!("msr ttbr0_el1, {}", "isb", in(reg) root | USER_ASID, options(nostack));
        }
    }
}

pub fn invalidate_alias(va: u64) {
    // SAFETY: Only AP changes on this global, page-sized supervisor leaf.
    // The operand contains VA[55:12], with the TTL and RES0 fields zero.
    unsafe {
        asm!("dsb ishst", "tlbi vaae1, {}", "dsb ish", "isb",
            in(reg) (va >> 12) & ((1 << 44) - 1), options(nostack));
    }
}

pub fn activate(root: u64, low: u64) {
    // SAFETY: All live locations retain permissions and memory attributes.
    // The new low root is empty, retiring the loader identity mappings.
    unsafe {
        asm!("dsb ishst", "msr ttbr0_el1, {}", "msr ttbr1_el1, {}", "isb",
            "tlbi vmalle1", "dsb ish", "isb", in(reg) low, in(reg) root, options(nostack));
    }
}

pub fn launch(boot: &BootInfo<'_>) -> ! {
    // SAFETY: The private stack and entry have been validated and remain
    // reachable through TTBR1. This is a no-return privileged transfer.
    unsafe {
        asm!("mov sp, x9", "br x10",
            in("x9") boot.first_sp(), in("x10") boot.first_pc(),
            in("x0") SELF, in("x1") SPACE, in("x2") boot.tx(), in("x3") boot.rx(),
            options(noreturn));
    }
}

pub fn invoke(entry: u64, number: u64, h: u64, m: u64, args: [u64; 4]) -> Reply {
    let (status, v0, v1);
    // SAFETY: The verified address is the resident, synchronous ABI gateway.
    unsafe {
        asm!("blr x16", in("x16") entry, in("x8") number,
            inlateout("x0") h => status, inlateout("x1") m => v0,
            inlateout("x2") args[0] => v1, in("x3") args[1], in("x4") args[2],
            in("x5") args[3], clobber_abi("C"));
    }
    Reply(status, v0, v1)
}

pub fn shutdown() -> ! {
    if at_el2() {
        // SAFETY: The virtualized virt preset supplies PSCI via EL3 SMC.
        // SYSTEM_OFF takes no pointers and has no returning continuation.
        unsafe { asm!("smc #0", "2: wfi", "b 2b", in("x0") 0x8400_0008u64, options(noreturn)); }
    }
    // SAFETY: The non-virtualized virt preset uses the PSCI HVC conduit.
    // SYSTEM_OFF has no pointer arguments and must not resume this context.
    unsafe {
        asm!("hvc #0", "2: wfi", "b 2b", in("x0") 0x8400_0008u64, options(noreturn));
    }
}

// SAFETY: PSCI starts the CPU with translation disabled at the physical
// trampoline. x0 addresses the private mailbox. High translation, vectors
// and the private stack are established before entering Rust.
global_asm!(
    r#"
.section .text.secondary,"ax"
.balign 4096
.globl glenda_secondary
glenda_secondary:
    msr daifset, #15
    msr spsel, #1
    dmb ishld
    ldp x1, x2, [x0, #0]
    ldp x3, x4, [x0, #16]
    ldp x5, x6, [x0, #32]
    ldp x7, x8, [x0, #48]
    mov x9, #0x04ff
    msr mair_el1, x9
    msr tcr_el1, x8
    msr ttbr0_el1, x1
    msr ttbr1_el1, x2
    isb
    tlbi vmalle1
    dsb sy
    isb
    msr sctlr_el1, x7
    isb
    br x3
.globl glenda_secondary_high
glenda_secondary_high:
    mov sp, x4
    msr ttbr0_el1, x6
    isb
    tlbi vmalle1
    dsb ish
    isb
    adrp x9, glenda_aarch64_vectors_vector
    add x9, x9, :lo12:glenda_aarch64_vectors_vector
    msr vbar_el1, x9
    isb
    mov x0, x5
    mrs x1, mpidr_el1
    mov x2, #0xffffff
    movk x2, #0xff, lsl #32
    and x1, x1, x2
    b glenda_secondary_main
"#
);

pub fn control() -> u64 {
    let value;
    // SAFETY: Read-only snapshot of the configured EL1 memory regime.
    unsafe {
        asm!("mrs {}, sctlr_el1", out(reg) value, options(nostack, nomem));
    }
    value
}
pub fn translation() -> u64 {
    let value;
    // SAFETY: Read-only snapshot of the configured EL1 translation regime.
    unsafe {
        asm!("mrs {}, tcr_el1", out(reg) value, options(nostack, nomem));
    }
    value
}
pub fn start_cpu(id: u64, entry: u64, context: u64) -> i64 {
    let status: i64;
    // SAFETY: PSCI CPU_ON64 with the verified MPIDR, physical trampoline and
    // resident mailbox. This platform uses the non-virtualized HVC conduit.
    unsafe {
        asm!("dsb sy", "hvc #0", inlateout("x0") 0xc400_0003u64 => status,
            in("x1") id, in("x2") entry, in("x3") context, clobber_abi("C"));
    }
    status
}

pub fn park() -> ! {
    // SAFETY: No execution permit has been installed on this core.
    unsafe {
        asm!("2: wfi", "b 2b", options(noreturn));
    }
}

pub const USER_SP: usize = 31;
pub const START_RX: usize = 3;
pub const INPUTS: [usize; 6] = [0, 1, 2, 3, 4, 5];
pub const OUTPUTS: [usize; 6] = INPUTS;
pub const NUMBER: usize = 8;

pub fn permission_fault(cause: u64, address: u64, write: bool) -> bool {
    let value: u64;
    // SAFETY: Lower-EL synchronous data abort with IRQs masked in EL1.
    unsafe {
        asm!("mrs {}, far_el1", out(reg) value, options(nomem, nostack));
    }
    cause >> 26 == 0x24
        && (0x0d..=0x0f).contains(&(cause & 0x3f))
        && cause & (1 << 10) == 0
        && (cause & (1 << 6) != 0) == write
        && value == address
}

// Vector tag used only for the lower-EL IRQ path, outside the ESR range.
pub const TIMER_CAUSE: u64 = u64::MAX;
pub fn at_el2() -> bool {
    let el:u64;
    // SAFETY: Reading CurrentEL does not change the execution level.
    unsafe { asm!("mrs {}, CurrentEL",out(reg) el, options(nomem,nostack)); }
    el==8
}

fn physical_timer() -> IntId {
    // With VHE the host CNTP registers alias CNTHP (PPI 10).
    IntId::ppi(if at_el2(){10}else{14})
}

pub fn setup_timer(boot: &BootInfo<'_>) -> Result<(), &'static str> {
    configure_timer(boot,boot.boot_cpu())?;
    spi::READY.store(true, core::sync::atomic::Ordering::Release);
    Ok(())
}

/// SMP mailbox startup is serialized with the boot CPU. Only the selected
/// redistributor and this PE's system registers may change on a secondary.
pub(crate) fn setup_secondary_timer(boot:&BootInfo<'_>, hwid:u64)->Result<(),&'static str>{
    if hwid==boot.boot_cpu()||at_el2(){return Err("invalid secondary timer")}
    configure_timer(boot,hwid)
}

fn configure_timer(boot:&BootInfo<'_>,hwid:u64)->Result<(),&'static str>{
    const DIST: u64 = spi::DIST;
    const REDIST: u64 = crate::platform::BASE + 0x7300_0000;
    let count = boot.cpu_count() as usize;
    let device = |va: u64, bytes: u64| {
        boot.memory()
            .find(|r| {
                r.kind == glenda_core::boot::MMIO
                    && r.flags == 3
                    && r.attr == 2
                    && r.va <= va
                    && r.va + r.bytes >= va + bytes
            })
            .ok_or("missing GICv3 bank")
    };
    device(DIST, size_of::<Gicd>() as u64)?;
    for slot in 0..count {
        let stride = size_of::<GicrSgi>() as u64;
        device(REDIST + slot as u64 * stride, stride)?;
    }
    // SAFETY: The EFI adapter publishes the distributor and contiguous
    // GICv3 redistributor windows as private Device mappings. None are
    // granted to services, and other processors cannot access the GIC MMIO during setup.
    let mut gic = unsafe {
        GicV3::new(
            UniqueMmioPointer::new(NonNull::new(DIST as *mut Gicd).unwrap()),
            NonNull::new(REDIST as *mut GicrSgi).unwrap(),
            count,
        )
    }
    .map_err(|_| "GICv3 layout")?;
    let mut primary = None;
    let mut seen = [false; glenda_core::boot::MAX_CPUS];
    for slot in 0..count {
        let ty = gic.redistributor(slot).map_err(|_| "GICv3 frame")?.typer();
        let stride = size_of::<GicrSgi>() as u64;
        let va = REDIST + slot as u64 * stride;
        let bank = device(va, stride)?;
        let cpu = boot
            .cpus()
            .find(|c| c.hwid == ty.core_mpidr())
            .ok_or("unknown GICv3 affinity")?;
        if ty.virtual_lpis_supported()
            || ty.last_redistributor() != (va + stride == bank.va + bank.bytes)
            || core::mem::replace(&mut seen[cpu.index as usize], true)
        {
            return Err("GICv3 topology");
        }
        if ty.core_mpidr() == hwid {
            primary = Some(slot);
        }
    }
    let slot = primary.ok_or("missing boot GICv3 affinity")?;
    // Grant EL0 only virtual counter reads. Keep the physical counter
    // and both timer controls privileged regardless of firmware defaults.
    let controls = CntkctlEl1::EL0PCTEN | CntkctlEl1::EL0PTEN | CntkctlEl1::EL0VTEN;
    write_cntkctl_el1((read_cntkctl_el1() - controls) | CntkctlEl1::EL0VCTEN);
    // SAFETY: Stop the firmware timer before enabling its interrupt.
    unsafe {
        asm!("msr cntp_ctl_el0, xzr", "isb", options(nostack));
    }
    let access = read_cntkctl_el1();
    if access.intersects(controls) || !access.contains(CntkctlEl1::EL0VCTEN) {
        return Err("EL0 counter access");
    }
    if hwid == boot.boot_cpu() {
        gic.enable_all_interrupts(false);
        gic.gicd_barrier();
        gic.setup(slot);
    } else {
        gic.init_cpu(slot);
        GicCpuInterface::enable_group1(true);
    }
    GicCpuInterface::set_priority_mask(0xff);
    gic.set_interrupt_priority(physical_timer(), Some(slot), 0x80)
        .map_err(|_| "timer priority")?;
    gic.enable_interrupt(physical_timer(), Some(slot), true)
        .map_err(|_| "timer PPI")?;
    if !at_el2() {
        gic.set_interrupt_priority(IntId::sgi(1), Some(slot), 0x60).map_err(|_| "SGI priority")?;
        gic.enable_interrupt(IntId::sgi(1), Some(slot), true).map_err(|_| "SGI enable")?;
    }
    gic.gicr_barrier(slot).map_err(|_| "timer enable")?;
    Ok(())
}

pub fn arm_timer(deadline: u64) -> Result<(), &'static str> {
    // SAFETY: The non-secure EL1 physical timer is private to this CPU.
    // The caller masks IRQs while changing the deadline and its owner.
    unsafe {
        asm!("dsb sy", "msr cntp_cval_el0, {}", "msr cntp_ctl_el0, {}", "isb",
            in(reg) deadline, in(reg) 1u64, options(nostack));
    }
    Ok(())
}

/// No EL0 context is live. DAIF.I keeps the IRQ on the pending list
/// until this code explicitly acknowledges and deactivates its PPI.
pub fn wait_until_timer(_deadline: u64) -> Result<(), &'static str> {
    // SAFETY: Only the current CPU's programmed timer is enabled. WFI
    // can complete spuriously, so inspect the pending ID before IAR.
    loop {
        let pending: u64;
        unsafe {
            asm!("dsb sy", "wfi", "mrs {}, ICC_HPPIR1_EL1", out(reg) pending, options(nostack));
        }
        if pending < 1020 {
            return acknowledge_timer();
        }
    }
}

pub fn acknowledge_timer() -> Result<(), &'static str> {
    if acknowledge_local_irq()? {
        return Err("unexpected scheduler interrupt");
    }
    Ok(())
}

// Claim once. Sampling HPPIR and then reading IAR separately could
// misidentify a higher-priority SGI racing the timer.
pub(crate) fn acknowledge_local_irq() -> Result<bool, &'static str> {
    let id = GicCpuInterface::get_and_acknowledge_interrupt(InterruptGroup::Group1)
        .ok_or("spurious IRQ")?;
    if id == physical_timer() {
        // SAFETY: Deassert the level source before its GIC deactivation.
        unsafe {
            asm!("msr cntp_ctl_el0, xzr", "isb", options(nostack));
        }
    }
    GicCpuInterface::end_interrupt(id, InterruptGroup::Group1);
    if id == physical_timer() {
        Ok(false)
    } else if id == IntId::sgi(1) && !at_el2() {
        Ok(true)
    } else {
        Err("unexpected IRQ")
    }
}

pub fn enable_preemption() {
    // SAFETY: Only the local timer is enabled and all vectors are resident.
    unsafe {
        asm!("msr daifclr, #2", "isb", options(nostack));
    }
}

pub fn disable_preemption() {
    // SAFETY: Synchronous local masking precedes any timer ownership change.
    unsafe {
        asm!("msr daifset, #2", "isb", options(nostack));
    }
}

pub fn stop_timer() -> Result<(), &'static str> {
    // SAFETY: The boot CPU owns this timer and IRQs are masked.
    unsafe {
        asm!("msr cntp_ctl_el0, xzr", "isb", options(nostack));
    }
    Ok(())
}

pub fn continuation(cause: u64, pc: u64) -> Option<u64> {
    (cause >> 26 == 0x15 && cause & 0xffff == 0 && pc & 3 == 0).then_some(pc)
}

// The native pair enters only after the resident/diagnostic choice is final.
// ASIDs 2 and 3 belong to its two immutable TTBR0s until poweroff. The first
// entry orders both sets of PTE writes and invalidates all old local entries.
const NATIVE_SENDER: u64 = 2 << 48;
const NATIVE_RECEIVER: u64 = 3 << 48;

pub fn enter_user(root: u64, pc: u64, sp: u64, kernel_sp: u64, args: [u64; 4]) -> ! {
    unsafe extern "C" {
        fn glenda_enter_user(root: u64, pc: u64, sp: u64, kernel_sp: u64, b0:u64,b1:u64,b2:u64,b3:u64) -> !;
    }
    // SAFETY: Only the lower translation root changes. The EL1 stack remains
    // privileged and no live Rust frame is resumed on the borrowed stack.
    unsafe { glenda_enter_user(root | NATIVE_SENDER, pc, sp, kernel_sp, args[0],args[1],args[2],args[3]) }
}

// SAFETY: The lower-EL synchronous vector lands on SP_EL1. It saves the
// complete integer register file, uses an aligned stack and accepts only
// the checked continuation of an EL0 SVC. The user program has its own page.
global_asm!(
    r#"
.section .text,"ax"
.globl glenda_enter_user
glenda_enter_user:
    dsb ishst
    msr ttbr0_el1, x0
    isb
    tlbi vmalle1
    dsb ish
    isb
    msr elr_el1, x1
    mov x9, #0x340
    msr spsr_el1, x9
    msr sp_el0, x2
    msr tpidr_el0, xzr
    mov sp, x3
    mov x0, x4
    mov x1, x5
    mov x2, x6
    mov x3, x7
    .irp n, 4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    mov x\n, xzr
    .endr
    eret
.globl glenda_aarch64_user_irq_vector
.hidden glenda_aarch64_user_irq_vector
glenda_aarch64_user_irq_vector:
    sub sp, sp, #256
    stp x0, x1, [sp]
    mov x1, #-1
    b .Luser_save
.globl glenda_aarch64_user_trap_vector
.hidden glenda_aarch64_user_trap_vector
glenda_aarch64_user_trap_vector:
    sub sp, sp, #256
    stp x0, x1, [sp]
    mrs x1, esr_el1
.Luser_save:
    .irp n, 2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    str x\n, [sp, #8*\n]
    .endr
    mrs x0, sp_el0
    str x0, [sp, #248]
    mov x0, sp
    mrs x2, elr_el1
    bl glenda_user_dispatch
    ldr x9, [sp, #248]
    msr sp_el0, x9
    msr elr_el1, x0
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    ldr x\n, [sp, #8*\n]
    .endr
    add sp, sp, #256
    eret

.section .text.user_fixture,"ax"
.balign 4096
.globl glenda_user_fixture
glenda_user_fixture:
    mov x22, x3
    ldr x19, [x22, #264]
    mov x20, #1
    movk x20, #0x474c, lsl #16
    cmp x0, #0x42
    b.ne .Luser_fail
    ldr x9, [x3,#296]
    cbnz x9, .Luser_fail
    ldr x9, [x3,#328]
    cbnz x9, .Luser_fail
    ldr x9, [x3,#376]
    cbnz x9, .Luser_fail

    mov x21, #0x22
    msr tpidr_el0, x21
    mov x8, x20
    mov x1, #1
    mov x3, xzr
    svc #0
    .globl glenda_user_query_return
glenda_user_query_return:
    cbnz x0, .Luser_fail
    cmp x1, #2
    b.ne .Luser_fail
    cmp x2, #1
    b.ne .Luser_fail
    mov x9, #{timer_page}
    mov x10, #0x1000000
.Lwait_timer:
    ldar x11, [x9]
    cbnz x11, .Lresume
    subs x10, x10, #1
    b.ne .Lwait_timer
    b .Luser_fail
.Lresume:
    cmp x11, x2
    b.ne .Luser_fail
    mov x9, #{rx_page}
    .globl glenda_user_write_rx
glenda_user_write_rx:
    str xzr, [x9]
    mov x9, #{kernel}
    .globl glenda_user_read_kernel
glenda_user_read_kernel:
    ldr x10, [x9]
    mrs x9, tpidr_el0
    cmp x9, x21
    b.ne .Luser_fail
    .macro reject num, method, handle, error
    mov x8, \num
    mov x0, #\handle
    mov x1, #\method
    mov x2, xzr
    svc #0
    cmn x0, #\error
    b.ne .Luser_fail
    cbnz x1, .Luser_fail
    cbnz x2, .Luser_fail
    .endm
    reject xzr, 1, 0x42, 1
    reject x20, 255, 0x42, 2
    reject x20, 1, 5, 3
    reject x20, 0x101, 0x42, 4
    reject x20, 0x203, 0x42, 5
    mov x0, #0x42
    mov x1, #4
    svc #0
    cbnz x0, .Luser_fail
    cbnz x1, .Luser_fail
    cbnz x2, .Luser_fail
    reject x20, 1, 0x42, 3

    // Both callers use private windows. Keep RX and self across context switches.
    .macro expect_reg reg, val
    mov x10, #\val
    cmp \reg, x10
    b.ne .Luser_fail
    .endm
    .macro expect_word base, off, val
    ldr x9, [\base, #\off]
    expect_reg x9, \val
    .endm
    .macro ipc_call handle, method, p0, p1, p2, status, out0, out1, p3=0
    mov x0, \handle
    mov x1, #\method
    mov x2, \p0
    mov x3, #\p1
    mov x4, #\p2
    mov x5, #\p3
    mov x8, x20
    svc #0
    expect_reg x0, \status
    expect_reg x1, \out0
    expect_reg x2, \out1
    .endm
    .macro submit_one cookie, first, head, status, value
    // Fresh SQ slots start zeroed. Write only the live fields.
    mov x9, #0x46
    str x9, [x23]
    mov x9, #\cookie
    str x9, [x23, #8]
    mov w9, #3
    str w9, [x23, #40]
    mov w9, #2
    strh w9, [x23, #44]
    mov w9, #0x6261
    strh w9, [x23, #64]
    dmb ish
    mov x9, #1
    ipc_call x19, 0x510, x9, \first, 1, 0, 1, \head
    mrs x9, tpidr_el0
    expect_reg x9, 0x22
    expect_word x22, 64, \head
    .if \first
    mov x9, #1
    ipc_call x19, 0x512, x9, \cookie, 0, 0, 0, 0
    .endif
    expect_word x22, 128, \head
    dmb ishld
    expect_word x24, 0, \cookie
    expect_word x24, 8, \status
    expect_word x24, 16, 0
    expect_word x24, 24, \value
    expect_word x24, 32, \head
    expect_word x24, 40, 0
    expect_word x24, 48, 1
    .endm
    .macro ack_to head
    dmb ish
    mov x9, #1
    ipc_call x19, 0x511, x9, \head, 0, 0, \head, \head
    expect_word x22, 72, \head
    .endm

    ldr x23, [x22, #40]
    add x23, x23, #2048
    add x24, x22, #2048
    submit_one 17, 0, 1, 0, 2
    ldr x25, [x22, #56]
    ipc_call x25, 0x702, xzr, 0, 0, 0, 1, 2
    mov x9, #2
    ipc_call x25, 0x703, x9, 1, 0, 0, 1, 2
    mov x9, #2
    ipc_call x25, 0x703, x9, 1, 0, -11, 0, 0
    ack_to 1

    ldr x9, [x22, #32]
    tbz x9, #8, .Lqueued
    mov x26, #0x46
    mov x27, #7
    ipc_call x26, 0x60f, x27, 11, 22, 0, 0, 66, 33
    expect_word x22, 192, 2
    ipc_call x26, 0x60f, x27, 11, 22, -16, 3, 2, 33
    ipc_call x26, 0x60f, x27, 11, 22, -10, 0, 0, 33
    mov x28, #1
    ipc_call x19, 0x517, x28, 3, 0, -11, 0, 0
    ipc_call x19, 0x517, x28, 3, 1, -12, 0, 0
    ipc_call x19, 0x518, x28, 3, 0, 0, 0, 0
    ipc_call x19, 0x517, x28, 3, -1, 0, 0, 66
    ipc_call x19, 0x517, x28, 3, 0, -6, 0, 0
    ipc_call x25, 0x702, xzr, 0, 0, 0, 1, 3
    mrs x9, tpidr_el0
    expect_reg x9, 0x22
    expect_word x22, 64, 1
    expect_word x22, 72, 1
    expect_word x22, 128, 1
    expect_word x22, 192, 3
    mov x26, #0x49
    mov x27, #3
    ipc_call x26, 0x60d, x27, 10, 20, 0, 0, 30, 41
    expect_word x22, 192, 3
    ipc_call x26, 0x60d, x27, 10, 20, -16, 41, 1, 41
    ipc_call x26, 0x60f, x27, 11, 22, -10, 0, 0, 33
    ipc_call x19, 0x517, x28, 41, 0, -6, 0, 0
    ipc_call x19, 0x515, x28, 41, 0, -11, 0, 0
    ipc_call x19, 0x515, x28, 41, 1, -12, 0, 0
    ipc_call x19, 0x516, x28, 41, 0, 0, 0, 0
    ipc_call x19, 0x515, x28, 41, -1, 0, 0, 30
    ipc_call x19, 0x515, x28, 41, 0, -6, 0, 0
    ipc_call x25, 0x702, xzr, 0, 0, 0, 1, 4
    expect_word x22, 64, 1
    expect_word x22, 72, 1
    expect_word x22, 128, 1
    expect_word x22, 192, 4
    .if {rounds}
    .macro send_bench op, extra, count
    mov x28, #\count
8:
    ipc_call x26, \op, x27, 10, 20, 0, 0, 30, \extra
    subs x28, x28, #1
    b.ne 8b
    .endm
    send_bench 0x60d, 41, {rounds}
    send_bench 0x60f, 0, 2*{rounds}
    send_bench 0x60d, 41, {rounds}
    expect_word x22, 64, 1
    expect_word x22, 72, 1
    expect_word x22, 128, 1
    expect_word x22, 192, 4
    .endif
.Lqueued:
    // Leave this message queued for cancellation.
    add x23, x23, #128
    add x24, x24, #128
    submit_one 18, 1, 2, -13, 0
    ack_to 2
    b .Luser_ok

.balign 4
.globl glenda_receiver_fixture
glenda_receiver_fixture:
    mov x22, x3
    ldr x19, [x22, #264]
    mov x20, #1
    movk x20, #0x474c, lsl #16
    expect_reg x0, 0x47
    mov x23, x0
    mrs x9, tpidr_el0
    expect_reg x9, 0
    expect_word x22, 312, 3
    mov x9, #1
    ipc_call x23, 0x601, x9, 0, 0, 0, 1, 0
    // RX.Control has a 32-byte header before the Receive record.
    add x22, x22, #1056
    ldr x24, [x22, #0]
    cbz x24, .Luser_fail
    expect_word x22, 8, 0
    expect_word x22, 24, 2
    expect_word x22, 32, 3
    expect_word x22, 40, 2
    expect_word x22, 48, 1
    expect_word x22, 64, 0x6261
    mov x9, #0x33
    msr tpidr_el0, x9
    ipc_call x23, 0x602, x24, 0, 2, 0, 0, 0
    ipc_call x23, 0x602, x24, 0, 2, -6, 0, 0
    sub x9, x22, #1024
    ldr x9, [x9]
    tbz x9, #8, .Luser_ok
    mov x25, #-1
    .macro receive_call id
    ipc_call x23, 0x615, x25, 0, 0, 0, \id, 7
    dmb ishld
    mrs x9, tpidr_el0
    expect_reg x9, 0x33
    ldur w9, [x22, #-24]
    expect_reg x9, 0x615
    ldurh w9, [x22, #-20]
    expect_reg x9, 128
    ldurh w9, [x22, #-18]
    expect_reg x9, 1
    expect_word x22, 0, \id
    expect_word x22, 8, 0
    expect_word x22, 16, 2
    expect_word x22, 24, 1
    expect_word x22, 32, 0x1001
    expect_word x22, 40, 1
    expect_word x22, 48, 0x1003
    expect_word x22, 56, 1
    expect_word x22, 64, 7
    expect_word x22, 72, 11
    expect_word x22, 80, 22
    expect_word x22, 88, 33
    ldr x24, [x22]
    .if \id == 3
    mov x9, #{timer_page}
.Lcall_irq:
    ldar x10, [x9]
    cbz x10, .Lcall_irq
    ipc_call x23, 0x603, x24, 0, 0, 0, 1, -1
    .endif
    mov x0, x23
    mov x1, #0x602
    mov x2, x24
    mov x3, xzr
    ldp x4, x9, [x22, #72]
    add x4, x4, x9
    ldr x9, [x22, #88]
    add x4, x4, x9
    mov x5, xzr
    mov x8, x20
    svc #0
    cbnz x0, .Luser_fail
    ipc_call x23, 0x602, x24, 0, 66, -6, 0, 0
    .endm
    receive_call 2
    receive_call 3
    .macro receive_short id
    mov x0, x23
    mov x1, #0x60e
    mov x2, x25
    mov x3, xzr
    mov x4, xzr
    mov x5, xzr
    mov x8, x20
    svc #0
    .if \id == 4
    .globl glenda_user_short_return
glenda_user_short_return:
    .endif
    expect_reg x0, 0
    expect_reg x1, 9
    expect_reg x2, \id
    expect_reg x3, 3
    expect_reg x4, 10
    expect_reg x5, 20
    mov x24, x2
    add x26, x4, x5
    expect_word x22, 0, 3
    expect_word x22, 88, 33
    .if \id == 5
    mov x9, #{timer_page}
.Lshort_irq:
    ldar x10, [x9]
    cmp x10, #2
    b.ne .Lshort_irq
    ipc_call x23, 0x603, x24, 0, 0, 0, 1, -1
    .endif
    mov x0, x23
    mov x1, #0x602
    mov x2, x24
    mov x3, xzr
    mov x4, x26
    mov x5, xzr
    mov x8, x20
    svc #0
    cbnz x0, .Luser_fail
    ipc_call x23, 0x602, x24, 0, 30, -6, 0, 0
    .endm
    receive_short 4
    receive_short 5
    .if {rounds}
    .macro serve_bench op, count
    mov x28, #\count
8:
    add x24, x24, #1
    mov x0, x23
    mov x1, #\op
    mov x2, x25
    mov x3, xzr
    mov x4, xzr
    mov x5, xzr
    mov x8, x20
    svc #0
    cbnz x0, .Luser_fail
    .if \op == 0x60e
    expect_reg x1, 9
    cmp x2, x24
    b.ne .Luser_fail
    expect_reg x3, 3
    add x4, x4, x5
    .else
    cmp x1, x24
    b.ne .Luser_fail
    expect_reg x2, 3
    dmb ishld
    expect_word x22, 8, 9
    ldp x4, x9, [x22, #72]
    add x4, x4, x9
    .endif
    mov x0, x23
    mov x1, #0x602
    mov x2, x24
    mov x3, xzr
    mov x5, xzr
    mov x8, x20
    svc #0
    cbnz x0, .Luser_fail
    subs x28, x28, #1
    b.ne 8b
    .endm
    serve_bench 0x60e, {rounds}
    serve_bench 0x615, 2*{rounds}
    serve_bench 0x60e, {rounds}
    .endif
    ipc_call x23, 0x615, x25, 0, 0, -11, 0, 0
.Luser_ok:
    mov x2, xzr
    b .Luser_exit
.Luser_fail:
    mov x2, #1
.Luser_exit:
    mov x0, x19
    mov x1, #0x526
    mov x3, #0
    mov x4, #0
    mov x5, #0
    mov x8, x20
    svc #0
    brk #0
"#,
    rounds = const crate::user::ROUNDS,
    timer_page = const crate::user::TIMER_PAGE,
    rx_page = const crate::user::RX,
    kernel = const crate::platform::BASE
);

pub fn publish_code(va: u64, bytes: u64) {
    // SAFETY: Staging pages are backed by exclusive normal cacheable RAM.
    // Clean all modified lines to PoU and invalidate every local I-cache
    // alias before making the new executable virtual address reachable.
    unsafe {
        let ctr: u64;
        asm!("mrs {}, ctr_el0", out(reg) ctr, options(nostack, nomem));
        let line = 4 << ((ctr >> 16) & 15);
        let mut current = va;
        while current < va + bytes {
            asm!("dc cvau, {}", in(reg) current, options(nostack));
            current += line;
        }
        asm!("dsb ish", "ic iallu", "dsb ish", "isb", options(nostack));
    }
}

// SAFETY: The verified leaf preserves x19 according to AAPCS64. Both stack
// tops are 16-byte aligned and the resident stack is still mapped on return.
global_asm!(
    r#"
.section .text,"ax"
.globl glenda_leaf_call
glenda_leaf_call:
    stp x19, x30, [sp, #-16]!
    mov x19, sp
    mov x16, x0
    mov sp, x1
    mov x0, x2
    mov x1, x3
    blr x16
    mov sp, x19
    ldp x19, x30, [sp], #16
    ret
"#
);

/// The kernel supplies the initial EL0t state. Subsequent images come only
/// from a synchronous EL0 trap, never from writable user memory.
pub struct UserState {
    status: u64,
    tls: u64,
    asid: u64,
}

impl UserState {
    pub fn initial() -> Self {
        Self {
            status: 0x340,
            tls: 0,
            asid: NATIVE_RECEIVER,
        }
    }
}

pub fn replace_user(low: u64, incoming: &mut UserState) {
    let (status, tls, old): (u64, u64, u64);
    // SAFETY: IRQs are masked. TTBR1 retains this trap frame, A1 is zero
    // and every EL0 leaf is nG. Each ASID is restored only with its original
    // pinned root. No PTE changes or ASID reuse occur between handoffs.
    unsafe {
        asm!(
            "mrs {status}, spsr_el1", "mrs {tls}, tpidr_el0",
            "mrs {old}, ttbr0_el1", "msr ttbr0_el1, {low}", "isb",
            "msr spsr_el1, {new_status}", "msr tpidr_el0, {new_tls}",
            status = out(reg) status, tls = out(reg) tls, old = out(reg) old,
            low = in(reg) low | incoming.asid,
            new_status = in(reg) incoming.status, new_tls = in(reg) incoming.tls,
            options(nostack)
        );
    }
    *incoming = UserState {
        status,
        tls,
        asid: old & (0xffffu64 << 48),
    };
}

#[path = "aarch64/hypervisor.rs"]
pub mod hypervisor;

pub(crate) fn local_irq_pending() -> bool {
    let id: u64;
    // SAFETY: A masked WFI can also return spuriously.
    unsafe { asm!("mrs {}, ICC_HPPIR1_EL1",out(reg)id,options(nostack)) };
    id < 1020
}
