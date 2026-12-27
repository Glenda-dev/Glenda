use super::*;
use crate::{
    paging::{PAGE, USER},
    tasks::{Frame, Trap, run_on},
};
use core::sync::atomic::{AtomicU64, Ordering::*};
static REQUEST: AtomicU64 = AtomicU64::new(0);
static ISSUED: AtomicU64 = AtomicU64::new(0);

// Both CPUs run this same test. No interrupt handler can run in the
// receiver's kernel interval. Wait for actual hardware pending state.
fn pending(timer: bool) -> bool {
    let value: u64;
    // SAFETY: The local interrupt controller was configured by startup.
    unsafe {
        use core::arch::asm;
        #[cfg(target_arch = "x86_64")]
        {
            let base: u32;
            asm!("rdmsr",in("ecx")0x1bu32,out("eax")base,out("edx")_,options(nostack));
            if base & 1024 != 0 {
                let irr: u32;
                asm!("rdmsr",in("ecx")0x821u32,out("eax")irr,out("edx")_,options(nostack));
                value = irr as u64;
            } else {
                value = ((machine::APIC + 0x210) as *const u32).read_volatile() as u64;
            }
        }
        #[cfg(target_arch = "aarch64")]
        {
            if timer {
                asm!("mrs {},cntp_ctl_el0",out(reg)value,options(nostack));
                return value & 7 == 5;
            }
            asm!("mrs {},ICC_HPPIR1_EL1",out(reg)value,options(nostack));
        }
        #[cfg(target_arch = "loongarch64")]
        {
            if timer {
                return machine::csr::<5>() & (1 << 11) != 0;
            }
            asm!("iocsrrd.w {}, {}",out(reg)value,in(reg)0x1000u64,options(nostack));
        }
        #[cfg(target_arch = "riscv64")]
        asm!("csrr {},sip",out(reg)value,options(nostack));
    }
    if cfg!(target_arch = "aarch64") {
        value == 1
    } else {
        let bit = if !timer {
            1
        } else if cfg!(target_arch = "riscv64") {
            5
        } else {
            0
        };
        value & (1 << bit) != 0
    }
}
fn request(n: u64) {
    REQUEST.store(n, Release);
    while ISSUED.load(Acquire) != n || !pending(false) {
        core::hint::spin_loop();
    }
}
static ROOT: AtomicU64 = AtomicU64::new(0);
static DATA: AtomicU64 = AtomicU64::new(0);
static RETIRED: AtomicU64 = AtomicU64::new(0);
static STEP: AtomicU64 = AtomicU64::new(0);
const PC: u64 = 0x100000;
const FLAG: u64 = 0x200000;
pub(super) fn init(tables: &mut Tables) -> Result<(), &'static str> {
    let root = tables.private_root()?;
    let code = tables.allocate()?;
    let data = tables.allocate()?;
    let va = tables.page_va(code)?;
    // Store a user marker, then branch to the same instruction forever.
    #[cfg(target_arch = "x86_64")]
    let bytes = [0x89u8, 0x07, 0xeb, 0xfe];
    #[cfg(target_arch = "aarch64")]
    let bytes = 0x14000000b9000020u64.to_le_bytes();
    #[cfg(target_arch = "riscv64")]
    let bytes = 0x6f00a5a023u64.to_le_bytes();
    #[cfg(target_arch = "loongarch64")]
    let bytes = 0x50000000298000a4u64.to_le_bytes();
    // SAFETY: Fresh private page before first activation.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), va as *mut u8, bytes.len()) };
    machine::publish_code(va, bytes.len() as u64);
    tables.map(root, PC, code, PAGE, USER | 5, 0)?;
    tables.map(root, FLAG, data, PAGE, USER | 3, 0)?;
    DATA.store(tables.page_va(data)?, Release);
    ROOT.store(root, Release);
    Ok(())
}
pub(super) fn run(i: usize, l: &Layout) {
    if l.boot.cpu_count() != 2 {
        return;
    }
    if i != 0 {
        #[cfg(target_arch = "aarch64")]
        super::arm::initialize(l, l.boot.cpus().nth(i).unwrap().hwid);
        #[cfg(target_arch = "x86_64")]
        machine::init_user_cpu(i, &l.boot).unwrap();
        #[cfg(target_arch = "riscv64")]
        super::rv::initialize(i, l).unwrap();
        #[cfg(target_arch = "loongarch64")]
        super::la::initialize(l).unwrap();
    }
    let root = ROOT.load(Acquire);
    let hz = l.boot.clock_hz();
    if i == 0 {
        machine::disable_preemption();
        machine::stop_timer().unwrap();
        #[cfg(target_arch = "x86_64")]
        machine::retire_boot_irq().unwrap();
    }
    online(i).unwrap();
    assert!(kick(MAX_CPUS).is_err());
    for receiver in [1, 0] {
        let base = if receiver == 1 { 0 } else { 3 };
        if i == receiver {
            STEP.store(base + 1, Release);
            let end = machine::ticks() + hz * 2;
            while kick_counts(i).0 == 0 && machine::ticks() < end {
                idle(i, end).unwrap();
            }
            assert_eq!(kick_counts(i), (1, 0));
            let mut f = Frame::new(PC, FLAG + PAGE);
            let marker = 0x1212 + i as u64;
            #[cfg(target_arch = "x86_64")]
            let (a, b) = (0, 7);
            #[cfg(target_arch = "aarch64")]
            let (a, b) = (0, 1);
            #[cfg(target_arch = "riscv64")]
            let (a, b) = (10, 11);
            #[cfg(target_arch = "loongarch64")]
            let (a, b) = (4, 5);
            f.regs[a] = marker;
            f.regs[b] = FLAG;
            f.regs[9] = 0x456789;
            f.tls = marker;
            #[cfg(target_arch = "x86_64")]
            {
                f.gs = marker + 4;
                f.xstate.0[64] = 6;
                f.xstate.0[20] = marker;
                f.xstate.0[72] = marker + 1;
            }
            #[cfg(target_arch = "aarch64")]
            {
                f.fp[0] = [marker, marker + 1];
            }
            #[cfg(target_arch = "riscv64")]
            {
                f.regs[4] = marker;
                f.fp[0] = marker;
            }
            #[cfg(target_arch = "loongarch64")]
            {
                f.regs[2] = marker;
                f.fp[0][0] = marker;
            }
            #[cfg(target_arch = "loongarch64")]
            {
                f.lasx = 2;
            }
            for round in 0..=33u64 {
                let interval = if round >= 32 { hz / 500 } else { hz * 2 };
                if (1..=32).contains(&round) {
                    let sequence = base * 64 + round * 2;
                    request(sequence - 1);
                    idle(i, machine::ticks() + hz).unwrap();
                    assert_eq!(kick_counts(i), (round + 1, round));
                    request(sequence);
                }
                #[cfg(target_arch = "riscv64")]
                super::rv::enter(root);
                #[cfg(target_arch = "loongarch64")]
                machine::publish_user(root);
                #[cfg(target_arch = "aarch64")]
                super::arm::prepare(l);
                let begin = machine::ticks();
                machine::arm_timer(begin + interval).unwrap();
                if round == 32 {
                    // Hold kernel interrupts masked until BOTH sources are pending.
                    while !pending(true) {
                        core::hint::spin_loop();
                    }
                    assert!(pending(false));
                }
                // SAFETY: CPU owns the frame and test root until interrupted.
                let mut trap = unsafe { run_on(i, &mut f, root) };
                if round == 32 && kick_counts(i).1 == round {
                    // Timer first. The kick must still be pending.
                    assert!(matches!(trap, Trap::Timer) && pending(false));
                    machine::arm_timer(machine::ticks() + hz).unwrap();
                    // SAFETY: Same exclusively owned frame and root.
                    trap = unsafe { run_on(i, &mut f, root) };
                }
                #[cfg(target_arch = "x86_64")]
                machine::retire_boot_irq().unwrap();
                if round == 33 {
                    // Reject a stale timer leaking across the previous stop.
                    assert!(machine::ticks().wrapping_sub(begin) >= interval / 2);
                }
                #[cfg(target_arch = "riscv64")]
                super::rv::leave(l.root);
                #[cfg(target_arch = "loongarch64")]
                machine::retire_user(l.root, l.low);
                assert!(matches!(trap, Trap::Timer));
                let received = round.min(32) + 1;
                assert_eq!(kick_counts(i), (received, received));
                assert_eq!(machine::root(), l.root);
                assert_eq!((f.regs[a], f.regs[b], f.regs[9]), (marker, FLAG, 0x456789));
                assert_eq!(f.pc, PC + if cfg!(target_arch = "x86_64") { 2 } else { 4 });
                assert_eq!(f.tls, marker);
                #[cfg(target_arch = "x86_64")]
                assert_eq!(
                    (f.gs, f.xstate.0[20], f.xstate.0[72]),
                    (marker + 4, marker, marker + 1)
                );
                #[cfg(target_arch = "aarch64")]
                assert_eq!(f.fp[0], [marker, marker + 1]);
                #[cfg(target_arch = "riscv64")]
                assert_eq!(f.fp[0], marker);
                #[cfg(target_arch = "loongarch64")]
                assert_eq!(f.fp[0][0], marker);
            }
            STEP.store(base + 2, Release);
            while STEP.load(Acquire) < base + 3 {
                core::hint::spin_loop();
            }
        } else {
            while STEP.load(Acquire) < base + 1 {
                core::hint::spin_loop();
            }
            kick(receiver).unwrap();
            // SAFETY: Read only this run's aligned flag via the shared kernel alias.
            while unsafe { (DATA.load(Acquire) as *const u32).read_volatile() }
                != 0x1212 + receiver as u32
            {
                core::hint::spin_loop();
            }
            kick(receiver).unwrap();
            for n in base * 64 + 1..=base * 64 + 64 {
                while REQUEST.load(Acquire) != n {
                    core::hint::spin_loop();
                }
                kick(receiver).unwrap();
                ISSUED.store(n, Release);
            }
            while STEP.load(Acquire) < base + 2 {
                core::hint::spin_loop();
            }
            STEP.store(base + 3, Release);
        }
    }
    offline(i).unwrap();
    assert!(kick(i).is_err());
    RETIRED.fetch_add(1, AcqRel);
    while RETIRED.load(Acquire) != 2 {
        core::hint::spin_loop();
    }
    if i == 0 {
        log(format_args!(
            "GLENDA:IPI directed=2 idle=66 user=66 pending=128 race=2 timer=2 regs=ok fp=ok tls=ok root=ok offline=denied"
        ));
    }
}
