//! Secondary processors enter through a one-page identity trampoline. Each
//! acknowledges its hardware identity and final translation root only after
//! retiring that mapping. No initial execution budget is granted to a sibling.

#[cfg(target_arch = "aarch64")]
mod arm;
#[cfg(target_arch = "aarch64")]
pub(crate) mod hosted;
pub(crate) mod ipi;
#[cfg(target_arch = "loongarch64")]
mod la;
pub(crate) use ipi::{idle, kick, kick_counts, offline, online, wait_notification};
pub(crate) mod permit;
mod rendezvous;
pub(crate) mod scheduler;
#[cfg(target_arch = "riscv64")]
mod rv;
pub(crate) mod user;
pub(crate) mod native;

use crate::{
    machine,
    paging::Tables,
    platform::{fail, log},
};
use core::sync::atomic::{AtomicU8, Ordering};
use glenda_core::boot::{BootInfo, MAX_CPUS};
use spin::Once;

const ONLINE: u8 = 1;
const QUIESCENT: u8 = 2;
static ACK: [AtomicU8; MAX_CPUS] = [const { AtomicU8::new(0) }; MAX_CPUS];
static LAYOUT: Once<Layout> = Once::new();

struct Layout {
    boot: BootInfo<'static>,
    root: u64,
    #[cfg(any(target_arch = "aarch64", target_arch = "loongarch64"))]
    low: u64,
    #[cfg(target_arch = "loongarch64")]
    temporary_va: u64,
    entry: u64,
}

unsafe extern "C" {
    #[cfg(not(target_arch = "x86_64"))]
    fn glenda_secondary();
    fn glenda_secondary_high();
}

pub fn prepare(boot: BootInfo<'static>, tables: &mut Tables) -> Result<(), &'static str> {
    ipi::cache(&boot);
    scheduler::window::prepare(tables);
    if !boot.cpus().any(|c| c.flags == 2) {
        return Ok(());
    }
    let temp = tables.private_root()?;
    #[cfg(target_arch = "x86_64")]
    let entry = machine::prepare_ap(boot, tables, temp)?;
    #[cfg(not(target_arch = "x86_64"))]
    let entry = {
        let entry = boot.image_pa() + (glenda_secondary as *const () as u64 - boot.image_va());
        tables.map(temp, entry, entry, crate::paging::PAGE, 5, 0)?;
        entry
    };
    for cpu in boot.cpus().filter(|c| c.flags == 2) {
        let context = [
            temp,
            tables.root,
            glenda_secondary_high as *const () as u64,
            cpu.stack_top,
            cpu.index as u64,
            tables.low,
            machine::control(),
            machine::translation(),
        ];
        if cpu.local & 7 != 0 || cpu.local_bytes < size_of_val(&context) as u64 {
            return Err("secondary context");
        }
        // SAFETY: The parser verified that each CPU's private area is writable,
        // exclusive and sufficiently large. No secondary has been started.
        unsafe {
            (cpu.local as *mut [u64; 8]).write(context);
        }
    }
    #[cfg(target_arch = "loongarch64")]
    let temporary_va = tables.page_va(temp)?;
    LAYOUT.call_once(|| Layout {
        #[cfg(target_arch = "loongarch64")]
        temporary_va,
        boot,
        root: tables.root,
        #[cfg(any(target_arch = "aarch64", target_arch = "loongarch64"))]
        low: tables.low,
        entry,
    });
    Ok(())
}

pub fn start() {
    let Some(layout) = LAYOUT.get() else {
        return;
    };
    rendezvous::prepare().unwrap_or_else(|_| fail("cross-CPU Call setup"));
    let mut count = 1;
    for cpu in layout.boot.cpus().filter(|c| c.flags == 2) {
        if ACK[cpu.index as usize]
            .compare_exchange(0, scheduler::STARTING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            fail("secondary already claimed");
        }
        #[cfg(target_arch = "x86_64")]
        let status = machine::start_cpu(
            cpu.hwid,
            layout.entry,
            cpu.local,
            layout.boot.boot_cpu(),
            layout.boot.clock_hz(),
        );
        #[cfg(not(target_arch = "x86_64"))]
        let status = {
            let record = layout
                .boot
                .memory()
                .find(|r| r.va != 0 && cpu.local >= r.va && cpu.local - r.va < r.bytes)
                .unwrap_or_else(|| fail("secondary area"));
            let context = record.pa + (cpu.local - record.va);
            machine::start_cpu(cpu.hwid, layout.entry, context)
        };
        if status != 0 {
            log(format_args!("secondary {} status {status}", cpu.hwid));
            fail("CPU start");
        }
        let await_state = |state| {
            let begin = machine::ticks();
            while ACK[cpu.index as usize].load(Ordering::Acquire) != state {
                if machine::ticks().wrapping_sub(begin) >= layout.boot.clock_hz() {
                    fail("secondary did not acknowledge");
                }
                core::hint::spin_loop();
            }
        };
        await_state(ONLINE);
        #[cfg(target_arch = "loongarch64")]
        log(format_args!(
            "GLENDA:AP index={} cpuid={} root={:#x} stack=private timer=irq",
            cpu.index, cpu.hwid, layout.root
        ));
        #[cfg(target_arch = "x86_64")]
        log(format_args!(
            "GLENDA:AP index={} apic={} root={:#x}",
            cpu.index, cpu.hwid, layout.root
        ));
        rendezvous::send(cpu.index as usize, layout.boot)
            .unwrap_or_else(|_| fail("cross-CPU Call send"));
        await_state(QUIESCENT);
        #[cfg(target_arch = "loongarch64")]
        {
            // SAFETY: The AP acknowledged the permanent low root and
            // no longer reads the bootstrap words in its private area.
            unsafe { (cpu.local as *mut [u64; 8]).write_volatile([0; 8]) };
        }
        count += 1;
    }
    #[cfg(target_arch = "x86_64")]
    if !machine::retire_ap(layout.entry, layout.root) {
        fail("SIPI retirement");
    }
    #[cfg(target_arch = "x86_64")]
    log(format_args!("GLENDA:SIPI_RETIRED"));
    #[cfg(target_arch = "loongarch64")]
    {
        // SAFETY: Every selected core has retired its temporary low root
        // and flushed its own TLB. The dedicated table is never reused.
        unsafe {
            core::ptr::write_bytes(
                layout.temporary_va as *mut u8,
                0,
                crate::paging::PAGE as usize,
            );
            core::arch::asm!("dbar 0", options(nostack));
        }
        log(format_args!("GLENDA:AP_RETIRED peers={}", count - 1));
    }
    if count != layout.boot.cpus().filter(|c| c.flags & 2 != 0).count() {
        fail("offline boot CPU");
    }
    log(format_args!(
        "GLENDA:CALL_REMOTE peers={} immediate={} deferred={}",
        count - 1,
        count - 1,
        count - 1
    ));
    log(format_args!("GLENDA:QUIESCENT peers={}", count - 1));
    log(format_args!("GLENDA:SMP"));
    log(format_args!(
        "online={count} boot_hwid={}",
        layout.boot.boot_cpu()
    ));
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn glenda_secondary_main(index: usize, hwid: u64) -> ! {
    let layout = LAYOUT.get().expect("secondary before boot");
    let cpu = layout.boot.cpus().nth(index).expect("unknown secondary");
    if cpu.hwid != hwid || cpu.flags != 2 || machine::root() != layout.root || machine::ticks() == 0
    {
        fail("secondary mismatch");
    }
    #[cfg(target_arch = "aarch64")]
    if hosted::selected(index) {
        hosted::serve(index, hwid, layout.boot);
    }
    #[cfg(target_arch = "loongarch64")]
    machine::secondary_check(&layout.boot, index, layout.low).unwrap_or_else(|e| fail(e));
    ACK[index].store(ONLINE, Ordering::Release);
    rendezvous::serve(index, layout.boot).unwrap_or_else(|_| fail("cross-CPU Call service"));
    // No execution permit is installed by the startup exchange.
    #[cfg(target_arch = "aarch64")]
    if native::selected() || user::selected(index, layout) {
        arm::initialize(layout, hwid);
    }
    ACK[index].store(QUIESCENT, Ordering::Release);
    if native::selected() {
        native::secondary(index, layout);
    }
    user::serve(index, layout);
    machine::park()
}
