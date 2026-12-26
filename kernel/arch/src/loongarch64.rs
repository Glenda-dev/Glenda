//! LoongArch64 PLV0 host, paired 4 KiB or 1 MiB translations, ASID zero.
use crate::platform::UART;
use core::arch::{asm, global_asm};
use glenda_core::{
    boot::BootInfo,
    invoke::{Reply, SELF, SPACE},
};

pub const MACHINE: u16 = 258;
pub const BITS: u8 = 48;
pub const TOP: u32 = 39;
pub const UART_PA: u64 = 0x1fe00000;
pub const DIRECT: u64 = 0xffff_8000_0000_0000;
pub const USER_SP: usize = 3;
pub const START_RX: usize = 7;
pub const INPUTS: [usize; 6] = [4, 5, 6, 7, 8, 9];
pub const OUTPUTS: [usize; 6] = INPUTS;
pub const NUMBER: usize = 11;
pub const TIMER_CAUSE: u64 = 0;

pub(crate) fn has_lasx() -> bool {
    let features: u64;
    // SAFETY: CPUCFG.2 is a read-only architectural feature query.
    unsafe {
        asm!("cpucfg {}, {}", out(reg) features, in(reg) 2_u64, options(nomem, nostack));
    }
    features & (1 << 7) != 0
}

global_asm!(include_str!("loongarch64/entry.S"));
global_asm!(include_str!("loongarch64/user.S"),rounds=const crate::user::ROUNDS,timer_page=const crate::user::TIMER_PAGE,rx_page=const crate::user::RX,kernel=const crate::platform::BASE as i64);

fn csr<const ID: u32>() -> u64 {
    let n;
    // SAFETY: Each call names a defined read-only or read/write PLV0 CSR.
    unsafe {
        asm!("csrrd {}, {id}",out(reg)n,id=const ID,options(nostack));
    }
    n
}
pub fn root() -> u64 {
    csr::<0x1a>()
}
pub fn ticks() -> u64 {
    let n;
    // SAFETY: Read the local constant-frequency counter.
    unsafe {
        asm!("rdtime.d {}, $zero",out(reg)n,options(nostack,nomem));
    }
    n
}
pub fn verify(boot: &BootInfo<'_>) -> bool {
    csr::<0>() & 31 == 16
        && csr::<0x20>() & 2047 == boot.boot_cpu()
        && boot.cpu_count() == 1
        && boot.pa_bits() <= 48
        && ticks() != 0
        && [
            csr::<0x180>(),
            csr::<0x181>(),
            csr::<0x182>(),
            csr::<0x183>(),
        ]
        .iter()
        .all(|v| v & 15 == 0)
}
pub fn put(byte: u8) {
    let port = (UART + 0x1e0) as *mut u8;
    // SAFETY: Every host root maps the PLV0-only 16550 UART page.
    unsafe {
        while port.add(5).read_volatile() & 32 == 0 {
            core::hint::spin_loop()
        }
        port.write_volatile(byte);
    }
}
pub fn table(pa: u64) -> u64 {
    pa
}
pub fn child(pte: u64) -> Option<u64> {
    (pte != 0 && pte & !0x0000_ffff_ffff_f000 == 0).then_some(pte)
}
pub fn leaf(pa: u64, flags: u32, attr: u16, block: bool) -> u64 {
    let mut pte = pa | 1;
    if block {
        assert!(pa & (crate::paging::BIG - 1) == 0 && flags == 3 && attr == 0);
        pte |= 1 << 6; // HUGE in the last directory, HGLOBAL remains clear.
    }
    if attr == 0 {
        pte |= 16;
    }
    if flags & 2 != 0 {
        pte |= 2;
    }
    if flags & 4 == 0 {
        pte |= 1 << 62;
    }
    if flags & crate::paging::USER != 0 {
        pte |= 12 | (1 << 63);
    }
    pte
}
pub fn install_refill(boot: &BootInfo<'_>) {
    unsafe extern "C" {
        fn glenda_refill();
    }
    let pa = boot.image_pa() + (glenda_refill as *const () as u64 - boot.image_va());
    assert_eq!(pa & 4095, 0);
    // SAFETY: TLBRENTRY takes a physical address. This resident, aligned
    // vector is position independent and handles both the loader and kernel
    // roots. Install it before publishing the first huge directory leaf.
    unsafe {
        asm!("csrwr {}, 0x88", "ibar 0", inout(reg) pa => _, options(nostack));
    }
}
pub fn activate(root: u64, low: u64) {
    // SAFETY: Interrupts are masked, stack and kernel text remain mapped.
    // All translations including paired entries are retired on ASID reuse.
    unsafe {
        asm!("dbar 0","csrwr {hi},0x1a","csrwr {lo},0x19","invtlb 0,$zero,$zero","ibar 0",hi=inout(reg)root=>_,lo=inout(reg)low=>_,options(nostack));
    }
}
pub fn publish_user(root: u64) {
    // SAFETY: The kernel remains mapped by PGDH. RPLV confines user pages
    // to PLV3, even on the privileged side of this transition.
    unsafe {
        asm!("dbar 0","csrwr {},0x19","invtlb 0,$zero,$zero","ibar 0",inout(reg)root=>_,options(nostack));
    }
}
pub fn retire_user(_: u64, low: u64) {
    publish_user(low)
}
pub fn invalidate_alias(_: u64) {
    // SAFETY: Edits to local leaf PTEs precede a full paired TLB flush.
    unsafe {
        asm!("dbar 0", "invtlb 0,$zero,$zero", "ibar 0", options(nostack));
    }
}
pub fn publish_code(_: u64, _: u64) {
    // SAFETY: Order the local code writes before any instruction fetch.
    unsafe {
        asm!("dbar 0", "ibar 0", options(nostack));
    }
}
pub fn launch(boot: &BootInfo<'_>) -> ! {
    // SAFETY: The private stack and first subject were checked by BootInfo.
    unsafe {
        asm!("move $sp,$t0","jr $t1",in("$r12")boot.first_sp(),in("$r13")boot.first_pc(),in("$r4")SELF,in("$r5")SPACE,in("$r6")boot.tx(),in("$r7")boot.rx(),options(noreturn));
    }
}
pub fn invoke(entry: u64, number: u64, h: u64, m: u64, args: [u64; 4]) -> Reply {
    let (s, a, b);
    // SAFETY: Only the pinned gateway can be selected as the target.
    unsafe {
        asm!("jirl $ra,$t0,0",in("$r12")entry,in("$r11")number,inlateout("$r4")h=>s,inlateout("$r5")m=>a,inlateout("$r6")args[0]=>b,in("$r7")args[1],in("$r8")args[2],in("$r9")args[3],clobber_abi("C"));
    }
    Reply(s, a, b)
}
pub fn shutdown() -> ! {
    // SAFETY: QEMU virt GED S5 request, in the host root.
    unsafe {
        ((crate::platform::BASE + 0x71f0_001c) as *mut u8).write_volatile(0x34);
    }
    park()
}
pub fn park() -> ! {
    loop {
        core::hint::spin_loop()
    }
}
pub fn control() -> u64 {
    csr::<0>()
}
pub fn translation() -> u64 {
    csr::<0x88>()
}
pub fn start_cpu(_: u64, _: u64, _: u64) -> i64 {
    -95
}

pub fn setup_timer(_: &BootInfo<'_>) -> Result<(), &'static str> {
    stop_timer()?;
    // SAFETY: The only interrupt enabled is the local CPU timer.
    unsafe {
        asm!("csrwr {},0x4",inout(reg)1u64<<11=>_,options(nostack));
    }
    Ok(())
}
pub fn arm_timer(deadline: u64) -> Result<(), &'static str> {
    let delta = deadline
        .saturating_sub(ticks())
        .max(4)
        .checked_next_multiple_of(4)
        .ok_or("timer range")?;
    // SAFETY: TCFG InitVal occupies bits 2 and above, periodic bit clear.
    unsafe {
        asm!("csrwr {},0x41",inout(reg)delta|1=>_,options(nostack));
    }
    Ok(())
}
pub fn wait_until_timer(deadline: u64) -> Result<(), &'static str> {
    // ECFG.LIE admits only the local timer. Leave CRMD.IE clear so the
    // pending bit wakes IDLE without entering the fault-only PLV0 vector.
    // A timer already pending before IDLE also satisfies its wake condition.
    while ticks() < deadline && csr::<0x5>() & (1 << 11) == 0 {
        // SAFETY: PLV0, with a one-shot timer armed by the caller. No
        // scheduler lock or active service loan spans this wait.
        unsafe { asm!("idle 0", options(nostack)) };
    }
    stop_timer()
}
pub fn acknowledge_timer() -> Result<(), &'static str> {
    stop_timer()
}
pub fn stop_timer() -> Result<(), &'static str> {
    // SAFETY: Stop before acknowledging a pending timer interrupt.
    unsafe {
        asm!("csrwr $zero,0x41","csrwr {},0x44",inout(reg)1u64=>_,options(nostack));
    }
    Ok(())
}
pub fn enable_preemption() {
    // SAFETY: Budget vector is installed before enabling interrupts.
    unsafe {
        asm!("la.local $t0, glenda_budget_vector","csrwr $t0,0xc","li.w $t0,4","li.w $t1,4","csrxchg $t0,$t1,0",out("$r12")_,out("$r13")_,options(nostack));
    }
}
pub fn disable_preemption() {
    // SAFETY: Restore the fault-only vector with interrupts masked.
    unsafe {
        asm!("li.w $t0,4","csrxchg $zero,$t0,0","la.local $t0, glenda_fault_vector","csrwr $t0,0xc",out("$r12")_,options(nostack));
    }
}
pub fn permission_fault(cause: u64, address: u64, write: bool) -> bool {
    csr::<7>() == address && cause == if write { 4 } else { 7 }
}
pub fn continuation(cause: u64, pc: u64) -> Option<u64> {
    if cause == 11 && pc & 3 == 0 {
        pc.checked_add(4)
    } else {
        None
    }
}
pub struct UserState;
impl UserState {
    pub fn initial() -> Self {
        Self
    }
}
pub fn replace_user(root: u64, _: &mut UserState) {
    publish_user(root);
}
pub fn enter_user(root: u64, pc: u64, sp: u64, kernel_sp: u64, args: [u64; 4]) -> ! {
    unsafe extern "C" {
        fn glenda_enter_user(pc: u64, sp: u64, ksp: u64, b0:u64,b1:u64,b2:u64,b3:u64) -> !;
    }
    publish_user(root);
    // SAFETY: The immutable fixture has an isolated RX page and stack.
    unsafe { glenda_enter_user(pc, sp, kernel_sp, args[0],args[1],args[2],args[3]) }
}
