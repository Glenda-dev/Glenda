//! Runtime storage loans are serialized by the signed service graph.
//! The IRQ root never contains the suspended storage or driver stacks.
//! Only the actual worker entering ENV can lend the current CPU identity.
use crate::{
    paging::Tables,
    platform::{detail, fail, options},
};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use glenda_core::boot::{BootInfo, Cpu, MAX_CPUS};
use spin::{Mutex, Once};

#[cfg(any(
    target_arch = "aarch64",
    target_arch = "x86_64",
    target_arch = "loongarch64"
))]
use crate::machine::block_irq::Plan;
#[cfg(target_arch = "riscv64")]
use crate::machine::plic::owner::Plan;
type Result<T> = core::result::Result<T, &'static str>;

/// Per-CPU interrupt route supplied by the platform. The common path
/// owns admission, tickets, the service stack and all terminal receipts.
/// The controller owns the interrupted root, vector and interrupt lines.
pub(crate) trait Route: Sized {
    const ID_NAME: &'static str;
    fn available(boot: &BootInfo<'_>, cpu: Cpu) -> bool;
    fn bind(boot: &BootInfo<'_>, tables: &mut Tables, cpu: Cpu) -> Result<Self>;
    fn hardware_id(&self) -> u64;
    fn owns_cpu(&self) -> bool;
    /// A service CPU may originate a request without being an interrupt
    /// destination. Only the latter can consume the driver lease.
    fn receives(&self) -> bool {
        true
    }
    fn transfer(&self, op: u64, offset: u64, key: u64) -> Result<(i64, u64, u64)>;
    fn erase(&self) -> u64;
}

static PLANS: [Once<Plan>; MAX_CPUS] = [const { Once::new() }; MAX_CPUS];
static ASYNC: AtomicBool = AtomicBool::new(false);
static REFILL: AtomicBool = AtomicBool::new(false);
pub(crate) fn refill() -> bool {
    REFILL.load(Relaxed)
}
static COMMIT: AtomicU64 = AtomicU64::new(0);
static WRITEBACK: AtomicBool = AtomicBool::new(false);
pub(crate) fn writeback() -> bool {
    WRITEBACK.load(Acquire)
}
pub(crate) fn track_writes() -> bool {
    COMMIT.load(Acquire) != 0 || writeback()
}
pub(crate) fn may_write(phase: u64) -> bool {
    phase < 64 && COMMIT.load(Acquire) & (1 << phase) != 0
}
static TRACE: AtomicU64 = AtomicU64::new(0);
pub(crate) fn asynchronous() -> bool {
    ASYNC.load(Acquire)
}
pub(crate) fn current() -> Option<usize> {
    (enabled() && asynchronous() && ORIGIN.load(Relaxed) < MAX_CPUS).then(|| CURRENT.load(Relaxed))
}
pub(crate) fn snapshot() {
    TRACE.store(
        ((ORIGIN.load(Relaxed) as u64) << 32) | CURRENT.load(Relaxed) as u64,
        Release,
    );
}
static REMOTE: AtomicBool = AtomicBool::new(false);
static ORIGIN: AtomicUsize = AtomicUsize::new(MAX_CPUS);
static LEASE: Mutex<()> = Mutex::new(());
static ACTIVE: AtomicBool = AtomicBool::new(false);
static CURRENT: AtomicUsize = AtomicUsize::new(0);
static TICKET: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicBool = AtomicBool::new(false);
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static VECTORS: AtomicU64 = AtomicU64::new(0);
static SLEEPS: AtomicU64 = AtomicU64::new(0);
static SERVED: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

#[repr(align(16))]
struct Stack([u8; 32768]);
static STACK: Mutex<Stack> = Mutex::new(Stack([0; 32768]));

pub(crate) struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        close()
    }
}

pub(crate) fn prepare(boot: &BootInfo<'_>, tables: &mut Tables) -> Result<Cleanup> {
    let mut modes = options()
        .text
        .split_ascii_whitespace()
        .filter_map(|v| v.strip_prefix("glenda.blk.runtime="));
    let mut writes = options()
        .text
        .split_ascii_whitespace()
        .filter_map(|v| v.strip_prefix("glenda.blk.commit="));
    let mode = modes.next();
    if let Some(value) = writes.next() {
        let mask = match value {
            "off" => 0,
            "1" | "commit" => 1 << 3,
            "all" => (1 << 2) | (1 << 3) | (1 << 5),
            _ => return Err("invalid journal write selection"),
        };
        if (mask != 0 && mode != Some("async")) || writes.next().is_some() {
            return Err("requires async journal commit");
        }
        COMMIT.store(mask, Release);
    }
    let mut homes = options()
        .text
        .split_ascii_whitespace()
        .filter_map(|v| v.strip_prefix("glenda.blk.writeback="));
    if let Some(value) = homes.next() {
        if mode != Some("async") || value != "1" || homes.next().is_some() {
            return Err("requires async writeback");
        }
        WRITEBACK.store(true, Release);
    }
    let mut refill = options()
        .text
        .split_ascii_whitespace()
        .filter_map(|v| v.strip_prefix("glenda.blk.refill="));
    if let Some(value) = refill.next() {
        if !may_write(2) || value != "1" || refill.next().is_some() {
            return Err("requires all journal writes for async refill");
        }
        REFILL.store(true, Release);
    }
    super::io_trace::configure(track_writes())?;
    let Some(mode) = mode else {
        return Ok(Cleanup);
    };
    if !matches!(mode, "local" | "auto" | "worker" | "async") || modes.next().is_some() {
        return Err("invalid runtime IRQ selection");
    }
    // No lane has been activated and no request can have been submitted.
    // Auto is the only explicit authorization for a polling fallback.
    if mode == "auto"
        && boot
            .cpus()
            .filter(|c| c.flags & 2 != 0)
            .any(|c| !Plan::available(boot, c))
    {
        detail(format_args!(
            "GLENDA:IO_FALLBACK reason=context tickets=0 mode=poll"
        ));
        return Ok(Cleanup);
    }
    let guard = Cleanup;
    if mode == "async"
        && options()
            .text
            .split_ascii_whitespace()
            .any(|v| v.starts_with("glenda.cpu.cycle="))
    {
        return Err("async volume unavailable during CPU cycle");
    }
    ASYNC.store(mode == "async", Release);
    REMOTE.store(matches!(mode, "worker" | "async"), Release);
    ACTIVE.store(true, Release);
    for c in boot.cpus().filter(|c| c.flags & 2 != 0) {
        let index = c.index as usize;
        let plan = Plan::bind(boot, tables, c)?;
        PLANS[index].call_once(|| plan);
        if c.flags == 3 {
            CURRENT.store(index, Relaxed)
        }
    }
    Ok(guard)
}

pub(crate) fn receives(index: usize) -> bool {
    PLANS
        .get(index)
        .and_then(Once::get)
        .is_some_and(Route::receives)
}
pub(crate) fn enabled() -> bool {
    ACTIVE.load(Acquire)
}

pub(crate) fn close() {
    if !ACTIVE.swap(false, AcqRel) {
        return;
    }
    let _lease = LEASE
        .try_lock()
        .unwrap_or_else(|| fail("live storage lease"));
    if !crate::resident::parallel::io::empty() {
        fail("live IO mailbox")
    }
    let _exclusive = STACK.try_lock().unwrap_or_else(|| fail("live runtime IRQ"));
    let mut bytes = 0;
    for (index, slot) in PLANS.iter().enumerate() {
        if let Some(plan) = slot.get() {
            bytes += plan.erase();
            detail(format_args!(
                "GLENDA:IO_CPU cpu={index} {}={} serviced={}",
                Plan::ID_NAME,
                plan.hardware_id(),
                SERVED[index].load(Relaxed)
            ));
        }
    }
    detail(format_args!(
        "GLENDA:IO_RETIRED tickets={} reads={} writes={} flushes={} vectors={} waits={} failed={} zeroed={bytes}",
        TICKET.load(Relaxed),
        COUNTS[0].load(Relaxed),
        COUNTS[1].load(Relaxed),
        COUNTS[2].load(Relaxed),
        VECTORS.load(Relaxed),
        SLEEPS.load(Relaxed),
        u8::from(FAILED.load(Relaxed))
    ));
}

pub(crate) struct Scope(usize);
pub(crate) fn scope(index: usize, origin: usize) -> Option<Scope> {
    enabled().then(|| {
        if ORIGIN.swap(origin, Relaxed) != MAX_CPUS {
            fail("nested service scope")
        }
        Scope(CURRENT.swap(index, Relaxed))
    })
}
impl Drop for Scope {
    fn drop(&mut self) {
        ORIGIN.store(MAX_CPUS, Relaxed);
        CURRENT.store(self.0, Relaxed)
    }
}

unsafe extern "C" {
    fn glenda_leaf_call(entry: u64, stack: u64, reason: u64, argument: u64) -> u64;
}

pub(crate) fn request(op: u64, offset: u64, length: u64) -> i64 {
    if !(4..=6).contains(&op)
        || (offset | length) % 512 != 0
        || length > 4 << 20
        || (op == 6) != (length == 0)
        || (op == 6 && offset != 0)
    {
        return -22;
    }
    let Some(_lease) = LEASE.try_lock() else {
        return -16;
    };
    if !enabled() || FAILED.load(Relaxed) {
        return -5;
    }
    let index = CURRENT.load(Relaxed);
    let Some(plan) = PLANS.get(index).and_then(Once::get) else {
        return -19;
    };
    if !plan.owns_cpu() {
        return -13;
    }
    snapshot();
    let args = [op, offset, length];
    let result = if REMOTE.load(Relaxed) && ORIGIN.load(Relaxed) != MAX_CPUS {
        crate::resident::parallel::io::submit(index, args)
    } else {
        execute(index, args)
    };
    if asynchronous() {
        report();
    }
    if result < 0 {
        FAILED.store(true, Release)
    }
    result
}

/// Exclusive local call or one acquired reservation. The driver ticket is
/// issued here, never in the preliminary worker selection protocol.
pub(crate) fn execute(index: usize, [op, offset, length]: [u64; 3]) -> i64 {
    let Some(mut stack) = STACK.try_lock() else {
        return -16;
    };
    let Some(plan) = PLANS.get(index).and_then(Once::get) else {
        return -19;
    };
    if !enabled() || FAILED.load(Relaxed) || !plan.owns_cpu() || !plan.receives() {
        return -13;
    }
    let ticket = TICKET.load(Relaxed) + 1;
    if ticket > u64::from(u32::MAX) {
        return -75;
    }
    TICKET.store(ticket, Relaxed);
    let key = ticket << 16 | length / 512;
    let top = stack.0.as_mut_ptr() as u64 + stack.0.len() as u64;
    let args = [op, offset, key];
    // SAFETY: Only this owner uses the aligned kernel-image stack. Entry
    // copies arguments before any IRQ root activation and returns after
    // restoration of the original service root. No pointer escapes.
    let result = unsafe {
        glenda_leaf_call(
            trampoline as *const () as u64,
            top,
            index as u64,
            args.as_ptr() as u64,
        )
    } as i64;
    stack.0.fill(0);
    if !plan.owns_cpu() {
        fail("runtime IRQ restore")
    }
    if result < 0 {
        FAILED.store(true, Release);
    }
    result
}

extern "C" fn trampoline(index: usize, args: *const [u64; 3]) -> i64 {
    let Some(plan) = PLANS[index].get() else {
        return -19;
    };
    // SAFETY: request owns the array until this entry returns.
    let [op, offset, key] = unsafe { args.read() };
    let (status, vectors, sleeps) = match plan.transfer(op, offset, key) {
        Ok(outcome) => outcome,
        Err(e) => {
            crate::platform::log(format_args!(
                "GLENDA:IO_ERROR cpu={index} ticket={} error={e}",
                key >> 16
            ));
            return -5;
        }
    };
    if status >= 0 {
        if status as u64 != (key & 65535) * 512 || vectors == 0 {
            return -5;
        }
        SERVED[index].fetch_add(1, Relaxed);
        COUNTS[(op - 4) as usize].fetch_add(1, Relaxed);
    }
    VECTORS.fetch_add(vectors, Relaxed);
    SLEEPS.fetch_add(sleeps, Relaxed);
    // Keep audit volume bounded, even for large dirty journals.
    if status < 0 || key >> 16 <= 64 {
        let receipt = Receipt {
            ticket: key >> 16,
            trace: TRACE.load(Acquire),
            index,
            op,
            offset,
            status,
            vectors,
            sleeps,
        };
        // Reporting is serialized by the borrower. In particular an
        // independent worker must not write the UART concurrently.
        if asynchronous() {
            if AUDIT.lock().replace(receipt).is_some() {
                fail("uncollected device receipt")
            }
        } else {
            receipt.report()
        }
    }
    status
}

static AUDIT: Mutex<Option<Receipt>> = Mutex::new(None);
struct Receipt {
    ticket: u64,
    trace: u64,
    index: usize,
    op: u64,
    offset: u64,
    status: i64,
    vectors: u64,
    sleeps: u64,
}
impl Receipt {
    fn report(self) {
        let Self {
            ticket,
            trace,
            index,
            op,
            offset,
            status,
            vectors,
            sleeps,
        } = self;
        detail(format_args!(
            "GLENDA:IO_OWNER ticket={ticket} origin={} executor={} target={index}",
            trace >> 32,
            trace as u32
        ));
        if status < 0 {
            detail(format_args!(
                "GLENDA:IO_REJECTED ticket={ticket} cpu={index} op={op} offset={offset} status={status} vectors={vectors} waits={sleeps}"
            ));
            return;
        }
        detail(format_args!(
            "GLENDA:IO_RECEIPT ticket={ticket} cpu={index} op={op} offset={offset} bytes={status} vectors={vectors} waits={sleeps}"
        ));
    }
}
pub(crate) fn report() {
    if let Some(receipt) = AUDIT.lock().take() {
        receipt.report()
    }
}
