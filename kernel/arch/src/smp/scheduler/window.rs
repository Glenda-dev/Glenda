//! Bootstrap-only GSC1 on two ordinary pages lent by the first subject.
//! There is a single writer. The direct aliases are reserved for kernel use.
//! Both grants, both policy mappings and all tickets retire before the RAM
//! can be handed to the product. No arbitrary frame may enter this path.
use super::*;
use crate::{
    paging::{PAGE, Tables},
    platform::{BASE, INITIAL},
    preempt,
};
use core::sync::atomic::AtomicU64;
use glenda_core::{
    boot::FREE,
    cspace::{AGAIN, BUSY, NO_RESOURCE, STALE},
    invoke::{ADDRESS, INVALID, NOTIFY, RANGE, SELF},
    ipc::{Control, Notification},
    scheduling::{Context, Cpu, Identity, Input, Pages, Retained, Retire, bind_record},
};
use spin::Mutex;
type Result<T> = core::result::Result<T, i64>;
const VA: u64 = BASE + 0x6e00_0000;
const FRAME: [u64; 2] = [0x4753_4300_0000_0001, 0x4753_4300_0000_0002];
static TABLE: AtomicU64 = AtomicU64::new(0);
static FIRST: Identity = Identity::new(SELF, 1);
static OWNER: Mutex<Option<Owner>> = Mutex::new(None);
type Local = Cpu<'static, 16, 1, 2>;

pub(crate) fn prepare(t: &mut Tables) {
    // Failure leaves this optional backend unavailable.
    if let Ok(page) = t.reserve_alias_page(VA) {
        TABLE.store(page, Release)
    }
}
struct Owner {
    cpu: Local,
    notify: Notification<1>,
    index: u32,
    handles: [u64; 2],
    pin: u64,
    pa: u64,
    direct: u64,
    retired: bool,
}
fn context<'a>(
    s: &'a mut Space<256>,
    notify: &'a mut Notification<1>,
    target: u64,
) -> Context<'a, 256, 1> {
    Context {
        space: s,
        subject: 1,
        notification: notify,
        target,
        allowed: 1,
        boot_root: true,
        admin: true,
    }
}
fn install(s: &mut Space<256>, oid: u64) -> Result<u64> {
    for h in 0x300..0x400 {
        match s.install(h, oid, 2, 16 | 32 | 64 | 256, false) {
            Ok(()) => return Ok(h),
            Err(BUSY | STALE) => continue,
            Err(e) => return Err(e),
        }
    }
    Err(NO_RESOURCE)
}
impl Owner {
    fn new(boot: &BootInfo<'_>, sched: u64, ram: (u64, u64, u64)) -> Result<Self> {
        let (h, pa, len) = ram;
        if TABLE.load(Acquire) == 0
            || boot.page() != PAGE
            || len < 2 * PAGE
            || !pa.is_multiple_of(PAGE)
        {
            return Err(NO_RESOURCE);
        }
        if !preempt::first_online() || ACK.iter().any(|v| v.load(Acquire) != 0) {
            return Err(BUSY);
        }
        let direct = machine::DIRECT.checked_add(pa).ok_or(RANGE)?;
        if direct.checked_add(len).is_none_or(|v| v > boot.image_va())
            || !boot
                .memory()
                .any(|r| r.kind == FREE && r.pa == pa && r.bytes == len && r.attr == 0)
        {
            return Err(RANGE);
        }
        let mut s = INITIAL.lock();
        if boot.scheduler_ram(&s, h)? != (pa, len) {
            return Err(DENIED);
        }
        let index = boot
            .resolve_scheduler(
                &s,
                Request {
                    number: INVOKE,
                    handle: sched,
                    method: 0x417,
                    args: [0; 4],
                },
            )?
            .index;
        let pin = s.admit(h, 0x210)?;
        let mut handles = [0; 2];
        let mut notify = Notification::new(NOTIFY);
        let admitted = (|| {
            for i in 0..2 {
                handles[i] = install(&mut s, FRAME[i])?
            }
            Local::bootstrap(boot, &mut context(&mut s, &mut notify, sched), &FIRST)
        })();
        match admitted {
            Ok(cpu) => Ok(Self {
                cpu,
                notify,
                index,
                handles,
                pin,
                pa,
                direct,
                retired: false,
            }),
            Err(e) => {
                for h in handles.into_iter().filter(|h| *h != 0) {
                    s.close(h)?
                }
                s.complete(pin)?;
                Err(e)
            }
        }
    }
    fn release(self) -> Result<()> {
        if !self.retired || slots().iter().any(|v| v.load(Acquire) != 0) {
            return Err(BUSY);
        }
        let Self {
            cpu,
            direct,
            handles,
            pin,
            ..
        } = self;
        drop(cpu);
        // SAFETY: Both translation invalidations completed. The bound kernel
        // references are gone and the RAM grant is still pinned exclusively.
        unsafe {
            for i in 0..2 * PAGE / 8 {
                ((direct + 8 * i) as *mut u64).write_volatile(0)
            }
            if (0..2 * PAGE / 8).any(|i| ((direct + 8 * i) as *const u64).read_volatile() != 0) {
                return Err(-21);
            }
        }
        let mut s = INITIAL.lock();
        for h in handles {
            s.close(h)?;
        }
        s.complete(pin)
    }
}
fn slots() -> &'static [AtomicU64; 2] {
    let page = TABLE.load(Acquire);
    assert_ne!(page, 0);
    // SAFETY: The two entries are permanently reserved in the kernel root.
    unsafe { &*(page as *const [AtomicU64; 2]) }
}
/// # Safety
/// One aligned alias of a pinned, exclusive bootstrap page. No reference
/// may survive its corresponding unmap or release.
unsafe fn words<'a>(va: u64) -> &'a [AtomicU64] {
    // SAFETY: The caller owns exactly one page of ordinary coherent memory.
    unsafe { core::slice::from_raw_parts(va as *const AtomicU64, (PAGE / 8) as usize) }
}
struct Drain(u64);
impl Retire for Drain {
    fn retire(&mut self, _cpu: u32, _epoch: u64, r: &Retained<'_>) -> Result<()> {
        if ACK.iter().any(|v| v.load(Acquire) != 0)
            || r.events[16].load(Acquire) != r.events[24].load(Acquire)
            || r.unpublished().next().is_some()
            || r.latest.iter().any(Option::is_some)
        {
            return Err(-21);
        }
        // First subject is inside Invoke. No second CPU or policy reader exists.
        for (i, slot) in slots().iter().enumerate() {
            let hw = if machine::MACHINE == 62 { 0x60 } else { 0 };
            let flags = if i == 0 { 3 } else { 1 };
            if slot.swap(0, AcqRel) & !hw
                != machine::leaf(self.0 + i as u64 * PAGE, flags, 0, false)
            {
                return Err(-21);
            }
            machine::invalidate_alias(VA + i as u64 * PAGE);
        }
        Ok(())
    }
}
pub(super) fn invoke(
    boot: &BootInfo<'_>,
    s: &mut Space<256>,
    r: Request,
    index: u32,
) -> Result<Reply> {
    let mut guard = OWNER.try_lock().ok_or(BUSY)?;
    let o = guard.as_mut().ok_or(UNSUPPORTED)?;
    if index != o.index {
        return Err(DENIED);
    }
    if o.retired {
        return Err(STALE);
    }
    let input = match r.method {
        0x410 => {
            // SAFETY: Caller identity, first stack and SCHED are verified. The
            // invoking first subject is the sole producer of its resident TX.
            let tx = unsafe { ((boot.tx() + 1024) as *const Control).read() };
            let args = bind_record(&tx)?;
            if args[0..2] != o.handles || args[2] != ADDRESS || args[6] != NOTIFY || args[8] != SELF
            {
                return Err(DENIED);
            }
            if !preempt::first_online() {
                return Err(BUSY);
            }
            if slots().iter().any(|v| v.load(Acquire) != 0) {
                return Err(BUSY);
            }
            // SAFETY: Direct aliases remain pinned in Owner until CPU retirement.
            let [decision, events] = unsafe { [words(o.direct), words(o.direct + PAGE)] };
            Input::Bind(
                Pages {
                    decision,
                    events,
                    frames: FRAME,
                    address: ADDRESS,
                    va: [VA, VA + PAGE],
                    granule: PAGE,
                },
                args,
            )
        }
        0x411 if r.args[2] != s.partition() => return Err(DENIED),
        0x415 => Input::Fallback(preempt::first_online()),
        _ => Input::None,
    };
    let c = &mut context(s, &mut o.notify, r.handle);
    let now = boot.now_ns(machine::ticks());
    let result = o.cpu.invoke(c, r, input, now);
    match (r.method, result.0) {
        (0x410, 0) => {
            for (i, slot) in slots().iter().enumerate() {
                let flags = if i == 0 { 3 } else { 1 };
                let leaf = machine::leaf(o.pa + i as u64 * PAGE, flags, 0, false);
                slot.store(leaf, Release);
                machine::invalidate_alias(VA + i as u64 * PAGE);
            }
        }
        (0x414, -16) => {
            // The only attached thread is already running on FirstBudget.
            o.cpu
                .poll(c, now)
                .unwrap_or_else(|_| fail("GSC1 budget retirement"));
        }
        (0x415, -16) => {
            o.cpu
                .retire_window(c, now, &mut Drain(o.pa))
                .unwrap_or_else(|_| fail("GSC1 uncertain retirement"));
            o.retired = true;
        }
        _ => {}
    }
    Ok(result)
}

pub(crate) fn run(
    boot: &BootInfo<'_>,
    entry: u64,
    handles: &[u64; MAX_CPUS],
    ram: (u64, u64, u64),
) {
    let cpu = boot
        .cpus()
        .find(|c| c.flags & 1 != 0)
        .expect("validated first CPU");
    let sched = handles[cpu.index as usize];
    let owner = match Owner::new(boot, sched, ram) {
        Ok(o) => o,
        Err(e) => {
            log(format_args!("GLENDA:SCHED_BIND unavailable={e}"));
            return;
        }
    };
    let [d, e] = owner.handles;
    *OWNER.lock() = Some(owner);
    let call = |method, args| machine::invoke(entry, INVOKE, sched, method, args);
    let finish = |ticket| machine::invoke(entry, INVOKE, SELF, 0x502, [ticket, 0, 0, 0]);
    let q = boot.first_budget();
    let period = boot.first_period();
    let bind = |reserved| {
        let args = [
            d,
            e,
            ADDRESS,
            VA,
            VA + PAGE,
            4,
            NOTIFY,
            1,
            SELF,
            reserved,
            period,
            0,
        ];
        let mut tx = [0u64; 128];
        tx[0] = 0x1_31434947;
        tx[1] = 0x0001_0080_0000_0410;
        tx[4..16].copy_from_slice(&args);
        // SAFETY: The initial thread owns the complete TX.Control for this call.
        unsafe { ((boot.tx() + 1024) as *mut [u64; 128]).write(tx) }
        call(0x410, [0; 4])
    };
    assert_eq!(bind(0), Reply::error(INVALID));
    let Reply(0, epoch, PAGE) = bind(q) else {
        fail("SchedBind")
    };
    assert_eq!(bind(q), Reply::error(BUSY));
    // SAFETY: Clear the caller's transient control body after its last use.
    unsafe { ((boot.tx() + 1024) as *mut [u64; 128]).write([0; 128]) }
    // SAFETY: Both active supervisor aliases were installed by 0410.
    // The policy writes decisions only, and drops both borrows before 0415.
    let amount = period - q;
    {
        let [dec, ev] = unsafe { [words(VA), words(VA + PAGE)] };
        assert_eq!(ev[0].load(Acquire), 0x1_31435347);
        assert_eq!(ev[2].load(Acquire), epoch);
        assert_eq!(ev[4].load(Acquire), PAGE);
        assert_eq!(call(0x411, [amount + 1, period, 1, 0]), Reply::error(AGAIN));
        if amount != 0 {
            let Reply(0, budget, end) = call(0x411, [amount, period, 1, 0]) else {
                fail("Budget")
            };
            for (j, v) in [SELF, 1, 1, budget, 1, end, 1, 0].into_iter().enumerate() {
                dec[32 + j].store(v, Release)
            }
            assert_eq!(call(0x412, [epoch, 0, 1, 0]), Reply(BUSY, 0, 0));
            assert_eq!(ev[8].load(Acquire), 0);
            assert_eq!(call(0x415, [epoch, 0, 0, 0]), Reply::error(BUSY));
            let Reply(-16, key, 0) = call(0x414, [budget, 0, 0, 0]) else {
                fail("BudgetDrop")
            };
            assert_eq!(finish(key), Reply(0, 0, 0));
            assert_eq!(finish(key), Reply::error(STALE));
        }
        assert_eq!(call(0x413, [epoch, 1, 0, 0]), Reply::error(RANGE));
        assert_eq!(call(0x413, [epoch, 0, 0, 0]), Reply(0, 0, 0));
    }
    let Reply(-16, key, 0) = call(0x415, [epoch, 0, 0, 0]) else {
        fail("SchedUnbind")
    };
    assert_eq!(finish(key), Reply(0, 0, 0));
    assert_eq!(finish(key), Reply::error(STALE));
    OWNER
        .lock()
        .take()
        .unwrap()
        .release()
        .unwrap_or_else(|_| fail("scheduler grant retirement"));
    log(format_args!(
        "GLENDA:SCHED_BIND cpu={} bytes={} reference={} available={} retired=2 cleared=2",
        cpu.index,
        2 * PAGE,
        q,
        amount
    ));
}
