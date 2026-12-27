//! Runtime storage loans are serialized by the signed service graph.
//! The IRQ root never contains the suspended storage or driver stacks.
//! Only the actual worker entering ENV can lend the current CPU identity.
mod selection;
use crate::{
    paging::Tables,
    platform::{detail, fail, options},
};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use glenda_core::boot::{BootInfo, Cpu, MAX_CPUS};
use selection::{Mode, Selection};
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
    /// A platform may describe a CPU which can originate IO only by
    /// forwarding it to one of the actual interrupt destinations.
    fn forward_only(_cpu: Cpu) -> bool {
        false
    }
    fn bind(boot: &BootInfo<'_>, tables: &mut Tables, cpu: Cpu, forward: bool) -> Result<Self>;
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
static CONFIG: Once<Selection> = Once::new();
pub(crate) fn refill() -> bool {
    CONFIG.get().is_some_and(|s| s.refill)
}
pub(crate) fn writeback() -> bool {
    CONFIG.get().is_some_and(|s| s.writeback)
}
pub(super) fn tracing() -> bool {
    CONFIG.get().is_some_and(|s| s.trace)
}
pub(crate) fn track_writes() -> bool {
    CONFIG.get().is_some_and(Selection::track_writes)
}
pub(crate) fn may_write(phase: u64) -> bool {
    CONFIG.get().is_some_and(|s| s.may_write(phase))
}
static TRACE: AtomicU64 = AtomicU64::new(0);
pub(crate) fn asynchronous() -> bool {
    CONFIG.get().is_some_and(|s| s.mode == Mode::Async)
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
static ORIGIN: AtomicUsize = AtomicUsize::new(MAX_CPUS);
static LEASE: Mutex<()> = Mutex::new(());
static CLOSED: AtomicBool = AtomicBool::new(false);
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

pub(crate) fn prepare(boot: &BootInfo<'_>, tables: &mut Tables, fabric: bool) -> Result<Cleanup> {
    let opts = options();
    let Some(config) =
        Selection::parse(opts.text, opts.level == glenda_boot_options::Level::Audit)?
    else {
        return Ok(Cleanup);
    };
    let request = config.mode;
    let (config, count) = config.negotiate(
        fabric,
        boot.cpus().filter(|c| c.flags & 2 != 0).map(|c| {
            let probe = request == Mode::Auto;
            (
                c.index as usize,
                probe && Plan::available(boot, c),
                probe && Plan::forward_only(c),
            )
        }),
    );
    let report = || {
        if matches!(request, Mode::Poll | Mode::Auto) {
            let request = if request == Mode::Auto {
                "auto"
            } else {
                "poll"
            };
            let mode = match config.mode {
                Mode::Local => "local",
                Mode::Async => "async",
                Mode::Poll => "poll",
                _ => unreachable!(),
            };
            detail(format_args!(
                "GLENDA:IO_POLICY request={request} mode={mode} cpus={count} journal={} writeback={} refill={}",
                u8::from(config.may_write(3)),
                u8::from(config.writeback),
                u8::from(config.refill)
            ));
        }
    };
    if config.mode == Mode::Poll {
        // This is the only point at which capability fallback is legal.
        // A later bind or transfer error never retries a published write.
        report();
        if request == Mode::Auto {
            detail(format_args!(
                "GLENDA:IO_FALLBACK reason=context tickets=0 mode=poll"
            ));
        }
        return Ok(Cleanup);
    }
    // One release publication after all required lanes have bound.
    // A failed bind still retires the earlier lanes without activating IO.
    let mut current = 0;
    for c in boot.cpus().filter(|c| c.flags & 2 != 0) {
        let index = c.index as usize;
        let plan = Plan::bind(boot, tables, c, config.forward()).inspect_err(|_| retire())?;
        PLANS[index].call_once(|| plan);
        if c.flags == 3 {
            current = index;
        }
    }
    CURRENT.store(current, Relaxed);
    CONFIG.call_once(|| config);
    report();
    Ok(Cleanup)
}

pub(crate) fn receives(index: usize) -> bool {
    PLANS
        .get(index)
        .and_then(Once::get)
        .is_some_and(Route::receives)
}
pub(crate) fn enabled() -> bool {
    CONFIG.get().is_some() && !CLOSED.load(Acquire)
}

pub(crate) fn close() {
    if CONFIG.get().is_some() && !CLOSED.swap(true, AcqRel) {
        retire();
    }
}

fn retire() {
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
    let result = if CONFIG.get().is_some_and(Selection::remote) && ORIGIN.load(Relaxed) != MAX_CPUS
    {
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
