//! A single pre-mount loan before user dispatch. The AP crosses to a
//! kernel-image stack before changing roots. READY and DONE are published
//! with a store-release, then DSB+SEV to wake a peer in its enrollment WFE.
use super::{
    AtomicUsize, BootInfo, Once, Plan, Result, Tables, asm, create, detail, erase, fail, machine,
    options, split,
};
use core::sync::atomic::Ordering::*;
use spin::Mutex;
const IDLE: usize = 0;
const READY: usize = 1;
const RUNNING: usize = 2;
const DONE: usize = 3;
const CLOSED: usize = 4;
static STATE: AtomicUsize = AtomicUsize::new(IDLE);
static WIDTH: AtomicUsize = AtomicUsize::new(0);
struct Loan {
    index: usize,
    origin: u64,
    plan: Plan,
}
static LOAN: Once<Loan> = Once::new();
static RESULT: Once<Result<()>> = Once::new();

#[repr(align(16))]
struct Stack([u8; 32768]);
static STACK: Mutex<Stack> = Mutex::new(Stack([0; 32768]));
unsafe extern "C" {
    fn glenda_leaf_call(entry: u64, stack: u64, reason: u64, argument: u64) -> u64;
}
pub(crate) struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        discard()
    }
}
pub(crate) fn prepare(boot: &BootInfo<'_>, tables: &mut Tables) -> Result<Cleanup> {
    if !options()
        .text
        .split_ascii_whitespace()
        .any(|s| s == "glenda.blk.irq=1")
    {
        return Ok(Cleanup);
    }
    let mut target = None;
    for s in options()
        .text
        .split_ascii_whitespace()
        .filter_map(|s| s.strip_prefix("glenda.blk.cpu="))
    {
        let index = s.parse::<usize>().map_err(|_| "invalid root CPU")?;
        if target.replace(index).is_some() {
            return Err("duplicate root CPU");
        }
    }
    let cpu = boot
        .cpus()
        .find(|c| c.flags & 2 != 0 && target.map_or(c.flags == 3, |i| i == c.index as usize))
        .ok_or("root CPU unavailable")?;
    let index = cpu.index as usize;
    let plan = create(boot, tables, index, cpu.hwid)?;
    LOAN.call_once(|| Loan {
        index,
        origin: boot.boot_cpu(),
        plan,
    });
    Ok(Cleanup)
}

fn discard() {
    if let Some(Loan { index, plan, .. }) = LOAN.get() {
        match STATE.swap(CLOSED, AcqRel) {
            CLOSED => (),
            IDLE | DONE => {
                erase(plan.va, plan.bytes);
                detail(format_args!(
                    "GLENDA:ROOT_CONTEXT cpu={index} mpidr={} retired=1 zeroed=1 bytes={}",
                    plan.mpidr, plan.bytes
                ));
            }
            _ => fail("live GIC preload"),
        }
    }
}

pub(crate) struct Reader<'a> {
    plan: &'a Plan,
    batches: u64,
    vectors: u64,
    sleeps: u64,
}
impl Reader<'_> {
    pub(crate) fn read(&mut self, width: u64, mut call: impl FnMut(u64) -> i64) -> Result<i64> {
        let (status, vectors, sleeps) = split(self.plan, |collect| {
            let tag = if collect {
                0x3143_5247_0000_0000
            } else {
                0x3149_5247_0000_0000
            };
            call(tag | width)
        })?;
        if vectors == 0 || status <= 0 {
            return Err("missing preload IRQ");
        }
        self.batches += 1;
        self.vectors += vectors;
        self.sleeps += sleeps;
        Ok(status)
    }
}

extern "C" fn trampoline(width: u64, root: u64) -> u64 {
    let loan = LOAN.get().unwrap_or_else(|| fail("preload owner"));
    let plan = &loan.plan;
    let low: u64;
    // SAFETY: preserve the enrolling CPU's original empty low root.
    unsafe { asm!("mrs {},ttbr0_el1",out(reg)low,options(nostack)) }
    machine::activate(plan.resident, plan.low);
    if !super::owner(plan) {
        fail("preload owner mismatch")
    }
    let mut reader = Reader {
        plan,
        batches: 0,
        vectors: 0,
        sleeps: 0,
    };
    let result = crate::resident::irq_preload(width, &mut reader);
    machine::activate(root, low);
    if machine::root() != root {
        fail("preload root restore")
    }
    if result.is_ok() {
        detail(format_args!(
            "GLENDA:ROOT_IRQ mpidr={} irq={} batches={} vectors={} waits={} retired=1",
            plan.mpidr, plan.irq, reader.batches, reader.vectors, reader.sleeps
        ));
    }
    RESULT.call_once(|| result);
    0
}
fn run(width: u64) {
    let mut stack = STACK
        .try_lock()
        .unwrap_or_else(|| fail("concurrent preload"));
    let top = stack.0.as_mut_ptr() as u64 + stack.0.len() as u64;
    // SAFETY: the serialized image stack is in all three roots. No service
    // or AP stack remains live in the dedicated IRQ root.
    unsafe { glenda_leaf_call(trampoline as *const () as u64, top, width, machine::root()) };
    stack.0.fill(0);
}
fn signal(state: usize) {
    STATE.store(state, Release);
    // SAFETY: no GIC interrupt is consumed by the event handshake.
    unsafe { asm!("dsb ish", "sev", options(nostack)) }
}
pub(crate) fn start(width: u64) -> Result<()> {
    let loan = LOAN.get().ok_or("no preload plan")?;
    if machine::root() != loan.plan.resident || STATE.load(Acquire) != IDLE {
        return Err("preload reentry");
    }
    if loan.origin == loan.plan.mpidr {
        STATE.store(RUNNING, Release);
        run(width);
        STATE.store(DONE, Release);
    } else {
        let timer: u64;
        // SAFETY: the initiating CPU has no live EL0 deadline.
        unsafe { asm!("mrs {},cntp_ctl_el0",out(reg)timer,options(nostack)) }
        if timer & 1 != 0 {
            return Err("preload timer busy");
        }
        let deadline = machine::ticks()
            .checked_add(loan.plan.hz.checked_mul(120).ok_or("preload clock")?)
            .ok_or("preload deadline")?;
        machine::arm_timer(deadline)?;
        WIDTH.store(width as usize, Relaxed);
        signal(READY);
        while STATE.load(Acquire) != DONE {
            if machine::ticks() >= deadline {
                fail("preload AP timeout")
            }
            // SAFETY: SEV announces completion; a masked timer bounds WFE.
            unsafe { asm!("wfe", options(nostack)) }
        }
        machine::stop_timer().unwrap_or_else(|e| fail(e));
    }
    discard();
    *RESULT.get().ok_or("missing preload receipt")?
}

pub(crate) fn serve(index: usize, boot: &BootInfo<'_>, root: u64) {
    if STATE.load(Acquire) != READY {
        return;
    }
    let loan = LOAN.get().unwrap_or_else(|| fail("missing preload plan"));
    if loan.index != index {
        return;
    }
    if !boot
        .cpus()
        .nth(index)
        .is_some_and(|c| c.hwid == loan.plan.mpidr && c.flags == 2)
        || boot.boot_cpu() != loan.origin
        || machine::root() != root
        || STATE
            .compare_exchange(READY, RUNNING, AcqRel, Acquire)
            .is_err()
    {
        fail("preload CPU enrollment")
    }
    run(WIDTH.load(Relaxed) as u64);
    signal(DONE);
}
