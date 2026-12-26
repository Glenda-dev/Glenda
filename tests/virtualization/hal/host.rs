#![no_std]
#![no_main]
//! QEMU's single physical CPU starts here in non-secure EL2h. The VM1
//! code being tested is the same HAL used by the Glenda kernel.
use core::arch::{asm, global_asm};
use core::fmt::Write;
#[path = "../../../kernel/arch/src/aarch64/hypervisor.rs"]
mod hypervisor;
const DIRECT: u64 = 0;
#[cfg(vm1_race)]
mod race;
fn put(x: u8) {
    // SAFETY: QEMU virt exposes PL011 at this identity-mapped address.
    unsafe { (0x9000000 as *mut u32).write_volatile(x as u32) }
}
struct Uart;
impl Write for Uart {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            put(b)
        }
        Ok(())
    }
}
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = writeln!(Uart, "panic {}", info);
    quit()
}
fn quit() -> ! {
    // SAFETY: The virtual host owns the SMC PSCI poweroff conduit.
    unsafe { asm!("smc #0",in("x0")0x84000008u64,options(noreturn)) }
}
fn arm_timer(deadline: u64) -> Result<(), &'static str> {
    // SAFETY: The host exclusively owns its EL2 timer and IRQ.
    unsafe {
        asm!("msr cntp_cval_el0, {}","msr cntp_ctl_el0, {}","isb",in(reg)deadline,in(reg)1u64)
    };
    Ok(())
}
fn wait_until_timer(_deadline: u64) -> Result<(), &'static str> {
    // SAFETY: The timer is armed and PPI 26 is the only enabled IRQ.
    loop {
        let id: u64;
        unsafe { asm!("dsb sy","wfi","mrs {},icc_hppir1_el1",out(reg)id) }
        if id < 1020 {
            return acknowledge_timer();
        }
    }
}
fn acknowledge_timer() -> Result<(), &'static str> {
    // SAFETY: Only PPI 26 is enabled, and the host masks IRQs.
    unsafe {
        let id: u64;
        asm!("mrs {},icc_iar1_el1",out(reg)id);
        asm!("msr cntp_ctl_el0,xzr","isb","msr icc_eoir1_el1,{}","isb",in(reg)id);
        if id != 26 {
            return Err("interrupt id");
        }
    }
    Ok(())
}
fn ticks() -> u64 {
    // SAFETY: EL2 owns the physical counter view.
    unsafe {
        let t: u64;
        asm!("mrs {},cntpct_el0",out(reg)t);
        t
    }
}
// SAFETY: Executed with exclusive control of the boot CPU, its vector
// table and identity-mapped stack, outside the stage-2 RAM grant.
global_asm!(
    r#"
.section .text.boot,"ax"
.globl _start
_start:
    msr daifset,#15
    mov x0,#0x42000000
    mov sp,x0
    adr x0,hostvectors
    msr vbar_el2,x0
    mov x0,#0x88000000
    movk x0,#4,lsl #32
    msr hcr_el2,x0
    isb
    mov x0,#0x300000
    msr cptr_el2,x0
    mov x0,#15
    msr icc_sre_el2,x0
    isb
    mov x0,#1
    msr icc_sre_el1,x0
    isb
    mov x0,#255
    msr icc_pmr_el1,x0
    mov x0,#1
    msr icc_igrpen1_el1,x0
    isb
    bl start
.balign 2048
hostvectors:
.rept 16
    b fault
    .balign 128
.endr
fault:
    mrs x0,esr_el2
    mrs x1,elr_el2
    mrs x2,far_el2
    bl crashed
"#
);
#[unsafe(no_mangle)]
fn crashed(esr: u64, pc: u64, far: u64) -> ! {
    let _ = writeln!(Uart, "host exception {esr:x} {pc:x} {far:x}");
    quit()
}
#[unsafe(no_mangle)]
fn start() -> ! {
    let _ = writeln!(Uart, "launching");
    // SAFETY: This fixture reserves 0x44100000..0x44140000 for EL2
    // tables and metadata, and 0x44004000 for its private mailbox. The Go monitor publishes the mailbox
    // before boot and only changes requests between handoff and reply.
    // The simulated GIC is private to the single host CPU.
    unsafe {
        (0x8000000 as *mut u32).write_volatile(0x12);
        (0x80a0014 as *mut u32).write_volatile(0);
        (0x80b0080 as *mut u32).write_volatile(u32::MAX);
        (0x80b041a as *mut u8).write_volatile(0x80);
        (0x80b0100 as *mut u32).write_volatile(1 << 26);
        #[cfg(vm1_race)]
        race::run();
        let mut prior = 0;
        loop {
            if !handoff(2) {
                break;
            }
            let params = (0x44004080 as *const [u64; 7]).read_volatile();
            let cfg = hypervisor::Config {
                ram_pa: 0x50000000,
                ram_bytes: 0x20000000,
                ram_gpa: 0x40000000,
                entry: params[0],
                arg0: params[1],
                arg1: params[2],
                rx_bytes: params[3],
                tables_pa: 0x44100000,
                cpu_count: params[4],
            };
            // SAFETY: The staging window is outside the guest grant. The
            // monitor has completed publication and awaits our reply.
            if params[6] > 0x0800_0000 || !(0x4000_0000..0x4800_0000).contains(&cfg.entry) {
                quit()
            }
            core::ptr::copy_nonoverlapping(
                0x7000_0000 as *const u8,
                (cfg.ram_pa + cfg.entry - cfg.ram_gpa) as *mut u8,
                params[6] as usize,
            );
            use glenda_core::{
                cspace::Space,
                hypervisor::{Lease, Sources},
            };
            let mut space = Space::<8>::new(1);
            space.install(1, 1, 4, 1 << 19, true).unwrap();
            space.install(2, 2, 4, 1 << 17, true).unwrap();
            space.install(3, 3, 1, 0x211, true).unwrap();
            // The stand-alone harness owns all RAM and the local CPU.
            if params[5] >= 99 {
                assert_eq!(hypervisor::supported() & 0x809, 0x809);
            }
            // Preparation performs an independent hardware probe even on
            // the intentional negative test using Cortex-A72.
            let mut lease = Lease::acquire(
                &mut space,
                Sources {
                    authority: 1,
                    cpu: 2,
                    ram: 3,
                    base: 0x44100000,
                    len: 0x2bf00000,
                    features: 0x809,
                },
                cfg.backing(),
            )
            .unwrap();
            let grant = lease.consume(&space).unwrap();
            let mut mailbox = Mailbox {
                oid: 0,
                pause: params[5] == 100,
            };
            let res = hypervisor::launch(cfg, &mut mailbox, grant);
            lease.release(&mut space).unwrap();
            if let Ok(stop) = res {
                assert!(mailbox.oid > prior && !mailbox.pause);
                prior = mailbox.oid;
                let _ = writeln!(Uart, "result {:?} root={}", stop, prior);
            } else {
                let _ = writeln!(Uart, "result {:?}", res);
                quit()
            }
        }
    }
    quit()
}

// The monitor publishes RAM for each new root (2) or the result of one
// serialized monitor call (1). A zero response requests host shutdown.
fn handoff(kind: u8) -> bool {
    // SAFETY: The host exclusively owns the identity-mapped PL011.
    unsafe {
        asm!("dsb sy");
        put(kind);
        while (0x09000018 as *mut u32).read_volatile() & 16 != 0 {
            core::hint::spin_loop()
        }
        let ack = (0x09000000 as *mut u32).read_volatile();
        asm!("dsb sy");
        ack == 1
    }
}

struct Mailbox {
    oid: u64,
    pause: bool,
}
impl hypervisor::Monitor for Mailbox {
    fn call(
        &mut self,
        words: &mut [u64; 16],
        owner: &mut glenda_core::hypervisor::Domain,
    ) -> Result<(), &'static str> {
        self.oid = owner.vm.info()[0];
        if self.pause && matches!(words[0], 1 | 2) {
            // Pause with an unconsumed MMIO exit. A hardware timer measures
            // the off-CPU interval. Resume must leave that exit completable.
            let start = ticks();
            let elapsed = owner.vm.virtual_count(start);
            let charged = owner.charged_ticks();
            owner.gate(3, start).map_err(|_| "pause")?;
            let delay = owner.vm.info()[9].div_ceil(10);
            let until = start + delay;
            arm_timer(until)?;
            wait_until_timer(until)?;
            let now = ticks();
            owner.gate(2, now).map_err(|_| "resume")?;
            assert!(owner.vm.virtual_count(now) >= elapsed + delay);
            assert_eq!(charged, owner.charged_ticks());
            self.pause = false;
            let _ = writeln!(Uart, "VM1 100ms pause resumed, charge unchanged");
        }
        // SAFETY: The mailbox is a separate host-private page. The
        // serial acknowledgement orders the two exclusive handoffs.
        unsafe {
            let mailbox = 0x44004000 as *mut u64;
            for (i, w) in words.iter().enumerate() {
                mailbox.add(i).write_volatile(*w);
            }
            if !handoff(1) {
                return Err("fixture transport");
            }
            for (i, w) in words.iter_mut().enumerate() {
                *w = mailbox.add(i).read_volatile();
            }
        }
        if words[0] != 0 {
            return Err("provider rejected command");
        }
        Ok(())
    }
}
