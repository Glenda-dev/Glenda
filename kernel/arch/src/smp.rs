//! Secondary processors enter through a one-page identity trampoline. Each
//! acknowledges its hardware identity and final translation root only after
//! retiring that mapping. No initial execution budget is granted to a sibling.

mod rendezvous;

use crate::{
    machine,
    paging::{PAGE, Tables},
    platform::{fail, log},
};
use core::sync::atomic::{AtomicBool, Ordering};
use glenda_core::boot::{BootInfo, MAX_CPUS};
use spin::Once;

static ACK: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
static LAYOUT: Once<Layout> = Once::new();

struct Layout {
    boot: BootInfo<'static>,
    root: u64,
    entry: u64,
}

unsafe extern "C" {
    fn glenda_secondary();
    fn glenda_secondary_high();
}

pub fn prepare(boot: BootInfo<'static>, tables: &mut Tables) -> Result<(), &'static str> {
    if !boot.cpus().any(|c| c.flags == 2) {
        return Ok(());
    }
    let entry = boot.image_pa() + (glenda_secondary as *const () as u64 - boot.image_va());
    let temp = tables.private_root()?;
    tables.map(temp, entry, entry, PAGE, 5, 0)?;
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
    LAYOUT.call_once(|| Layout {
        boot,
        root: tables.root,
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
        let record = layout
            .boot
            .memory()
            .find(|r| r.va != 0 && cpu.local >= r.va && cpu.local - r.va < r.bytes)
            .unwrap_or_else(|| fail("secondary area"));
        let context = record.pa + (cpu.local - record.va);
        let status = machine::start_cpu(cpu.hwid, layout.entry, context);
        if status != 0 {
            log(format_args!("secondary {} status {status}", cpu.hwid));
            fail("CPU start");
        }
        let begin = machine::ticks();
        while !ACK[cpu.index as usize].load(Ordering::Acquire) {
            if machine::ticks().wrapping_sub(begin) >= layout.boot.clock_hz() {
                fail("secondary did not acknowledge");
            }
            core::hint::spin_loop();
        }
        rendezvous::send(cpu.index as usize, layout.boot)
            .unwrap_or_else(|_| fail("cross-CPU Call send"));
        count += 1;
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
    log(format_args!("GLENDA:SMP"));
    log(format_args!(
        "online={count} boot_hwid={}",
        layout.boot.boot_cpu()
    ));
}

#[unsafe(no_mangle)]
extern "C" fn glenda_secondary_main(index: usize, hwid: u64) -> ! {
    let layout = LAYOUT.get().expect("secondary before boot");
    let cpu = layout.boot.cpus().nth(index).expect("unknown secondary");
    if cpu.hwid != hwid || cpu.flags != 2 || machine::root() != layout.root || machine::ticks() == 0
    {
        fail("secondary mismatch");
    }
    ACK[index].store(true, Ordering::Release);
    rendezvous::serve(index, layout.boot).unwrap_or_else(|_| fail("cross-CPU Call service"));
    machine::park()
}
