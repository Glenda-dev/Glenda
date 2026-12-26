//! One isolated, signed XNU handoff. The supervisor owns the user root,
//! mapping pins and scheduler capability until the final quiescence ack.
use super::*;
use crate::tasks::{self, Frame, Trap};
use core::{arch::asm, sync::atomic::AtomicUsize};
use spin::Mutex;
static TARGET: AtomicUsize = AtomicUsize::new(MAX_CPUS);
static REQUEST: Mutex<Option<(u64, Frame)>> = Mutex::new(None);
static RESULT: Mutex<Option<(Trap, Frame)>> = Mutex::new(None);
const RUN: u8 = 3;
const RETURNED: u8 = 4;
const EXIT: u8 = 5;
pub(super) fn selected(index: usize) -> bool {
    TARGET.load(Ordering::Acquire) == index
}
fn signal(index: usize, phase: u8) {
    ACK[index].store(phase, Ordering::Release);
    // SAFETY: publish the mailbox before notifying the other core.
    unsafe { asm!("dsb ish", "sev", options(nostack)) }
}
fn wait(index: usize, phase: u8, boot: BootInfo<'_>) {
    let start = machine::ticks();
    while ACK[index].load(Ordering::Acquire) != phase {
        if machine::ticks().wrapping_sub(start) > boot.clock_hz() {
            // Never hand the root back to an allocator on unknown outcome.
            fail("external secondary handshake timeout")
        }
        core::hint::spin_loop();
    }
}
pub struct Worker {
    index: usize,
}
impl Worker {
    pub fn start(dst: u64) -> Result<Self, &'static str> {
        let l = LAYOUT.get().ok_or("no secondary trampoline")?;
        let cpu = l
            .boot
            .cpus()
            .find(|c| u64::from(c.index) == dst && c.flags == 2)
            .ok_or("no external secondary")?;
        let index = cpu.index as usize;
        let area = l
            .boot
            .memory()
            .find(|r| r.va != 0 && cpu.local >= r.va && cpu.local - r.va < r.bytes)
            .ok_or("secondary mailbox")?;
        if machine::at_el2()
            || ACK[index].load(Ordering::Acquire) != 0
            || TARGET
                .compare_exchange(MAX_CPUS, index, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Err("secondary already used");
        }
        if machine::start_cpu(cpu.hwid, l.entry, area.pa + (cpu.local - area.va)) != 0 {
            return Err("secondary PSCI");
        }
        wait(index, ONLINE, l.boot);
        Ok(Self { index })
    }
    /// # Safety
    /// The scheduler has consumed the sole permit. The caller retains
    /// the live SCHED grant and pinned root through the acknowledgment.
    pub unsafe fn run(&self, root: u64, f: &mut Frame) -> Trap {
        let boot = LAYOUT.get().unwrap().boot;
        *REQUEST.lock() = Some((root, *f));
        signal(self.index, RUN);
        wait(self.index, RETURNED, boot);
        let (trap, saved) = RESULT.lock().take().expect("missing external context");
        *f = saved;
        trap
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        signal(self.index, EXIT);
        wait(self.index, QUIESCENT, LAYOUT.get().unwrap().boot)
    }
}
pub(super) fn serve(index: usize, hwid: u64, boot: BootInfo<'_>) -> ! {
    machine::setup_secondary_timer(&boot, hwid).unwrap_or_else(|e| fail(e));
    signal(index, ONLINE);
    loop {
        match ACK[index].load(Ordering::Acquire) {
            EXIT => break,
            RUN => {
                let (root, mut f) = REQUEST
                    .lock()
                    .take()
                    .expect("external permit not published");
                machine::arm_timer(machine::ticks() + boot.clock_hz().div_ceil(1000))
                    .unwrap_or_else(|e| fail(e));
                // SAFETY: Worker::run holds a live permit, all pages stay
                // pinned, and the source PE left this ASID before handoff.
                let trap = unsafe { tasks::run(&mut f, root) };
                machine::stop_timer().unwrap_or_else(|e| fail(e));
                *RESULT.lock() = Some((trap, f));
                signal(index, RETURNED);
            }
            _ => {
                // SAFETY: every new request sets the event after release.
                unsafe { asm!("wfe", options(nostack)) }
            }
        }
    }
    signal(index, QUIESCENT);
    machine::park()
}
