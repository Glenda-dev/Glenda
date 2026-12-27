//! LoongArch64 PLV0 host, paired 4 KiB or 1 MiB translations, ASID zero.
use core::arch::{asm, global_asm};
use glenda_core::{
    boot::BootInfo,
    invoke::{Reply, SELF, SPACE},
};

#[path="loongarch64/block_irq.rs"]
pub(crate) mod block_irq;
pub const MACHINE: u16 = 258;
pub const BITS: u8 = 48;
pub const TOP: u32 = 39;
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

global_asm!(
    include_str!("loongarch64/entry.S"),
    pwcl=const 12|(9<<5)|(21<<10)|(9<<15)|(30<<20)|(9<<25),
    pwch=const 39|(9<<6)
);
global_asm!(include_str!("loongarch64/user.S"),rounds=const crate::user::ROUNDS,timer_page=const crate::user::TIMER_PAGE,rx_page=const crate::user::RX,kernel=const crate::platform::BASE as i64);

pub(crate) fn csr<const ID: u32>() -> u64 {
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
    csr::<0x20>() & 2047 == boot.boot_cpu() && verify_local(boot)
}
fn verify_local(boot: &BootInfo<'_>) -> bool {
    csr::<0>() & 31 == 16
        && boot.cpus().any(|c| c.hwid == csr::<0x20>() & 2047)
        && boot.cpu_count() >= 1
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
pub(crate) use crate::serial::put;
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
    if let Some(hw) = crate::hardware::power()
        && hw.sleep.bytes == 1
    {
        // SAFETY: The QEMU virt GED grants this one RW byte. Reduced
        // hardware S5 is type five in bits 4:2 with SLP_EN in bit 5.
        unsafe { (hw.sleep.va as *mut u8).write_volatile((5 << 2) | (1 << 5)) }
    }
    park()
}
pub fn park() -> ! {
    loop {
        // SAFETY: No active user, budget or work remains on this CPU.
        unsafe { asm!("idle 0", options(nostack)) }
    }
}
pub fn control() -> u64 {
    csr::<0>()
}
pub fn translation() -> u64 {
    csr::<0x88>()
}
// Firmware owns all IOCSR mailboxes at handoff. Only mailbox zero is
// defined to transfer the entry. The BSP starts one CPU at a time.
#[unsafe(no_mangle)]
static GLENDA_LA_MAIL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub fn start_cpu(id: u64, entry: u64, context: u64) -> i64 {
    if id >= 2048
        || id == csr::<0x20>() & 2047
        || entry == 0
        || entry & 4095 != 0
        || context & 7 != 0
        || context == 0
    {
        return -22;
    }
    let to = (1u64 << 31) | (id << 16);
    if GLENDA_LA_MAIL
        .compare_exchange(
            0,
            context,
            core::sync::atomic::Ordering::Release,
            core::sync::atomic::Ordering::Relaxed,
        )
        .is_err()
    {
        return -16;
    }
    // SAFETY: Publish the physical entry to this parked hart, high half
    // first, then wake it with the firmware boot IPI (action zero).
    unsafe {
        asm!("dbar 0", options(nostack));
        for half in [1u64, 0] {
            let encoded = to | (half << 2) | ((entry >> (half * 32)) << 32);
            asm!("iocsrwr.d {}, {}",in(reg)encoded,in(reg)0x1048u64,options(nostack));
        }
        asm!("dbar 0","iocsrwr.w {}, {}","dbar 0",in(reg)to,in(reg)0x1040u64,options(nostack));
    }
    0
}

// Validate secondary ownership before opening a single local timer
// window. No service permit, queue or BSP replenishment is involved.
pub(crate) fn secondary_check(
    boot: &BootInfo<'_>,
    index: usize,
    low: u64,
) -> Result<(), &'static str> {
    unsafe extern "C" {
        fn glenda_refill();
        fn glenda_fault_vector();
    }
    let cpu = boot.cpus().nth(index).ok_or("unknown AP")?;
    let stack: u64;
    // SAFETY: Inspect the current PLV0 stack without modifying it.
    unsafe { asm!("move {}, $sp", out(reg)stack,options(nostack,nomem)) }
    let refill = boot.image_pa() + (glenda_refill as *const () as u64 - boot.image_va());
    if !verify_local(boot)
        || csr::<0xc>() != glenda_fault_vector as *const () as u64
        || csr::<0x88>() != refill
        || csr::<0x19>() != low
        || (csr::<0x21>() & 15) < 5
        || stack < cpu.stack_top - cpu.stack_bytes
        || stack >= cpu.stack_top
    {
        return Err("secondary stack or translation");
    }
    let local = boot
        .memory()
        .find(|m| m.va != 0 && m.va <= cpu.local && cpu.local - m.va < m.bytes)
        .ok_or("AP local mapping")?;
    if GLENDA_LA_MAIL.swap(0, core::sync::atomic::Ordering::AcqRel)
        != local.pa + (cpu.local - local.va)
    {
        return Err("AP mailbox changed");
    }
    setup_timer(boot)?;
    let before = ticks();
    let deadline = before
        .checked_add(boot.clock_hz().div_ceil(1000))
        .ok_or("AP timer overflow")?;
    arm_timer(deadline)?;
    // SAFETY: The AP owns its vector, scratch CSRs and timer. ECFG
    // admits only the one-shot timer. ERTN restores interrupts masked.
    unsafe {
        asm!("csrwr $zero, 0x34","la.local $t0, glenda_ap_timer_vector",
             "csrwr $t0, 0xc","li.w $t0, 4","li.w $t1, 4","csrxchg $t0, $t1, 0",
             out("$r12")_, out("$r13")_,options(nostack));
    }
    while csr::<0x34>() == 0 && ticks().wrapping_sub(before) < boot.clock_hz() / 2 {
        core::hint::spin_loop();
    }
    disable_preemption();
    let ok = csr::<0x34>() == 1 && ticks() >= deadline && csr::<5>() & (1 << 11) == 0;
    stop_timer()?;
    // SAFETY: The timer has stopped and the AP is leaving diagnostic mode.
    unsafe {
        asm!("csrwr $zero, 4","csrwr $zero, 0x34","csrwr {},0xc",inout(reg)glenda_fault_vector as *const () as u64=>_,options(nostack))
    }
    if !ok {
        return Err("AP local timer");
    }
    Ok(())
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
