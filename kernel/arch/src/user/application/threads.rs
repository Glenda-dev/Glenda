//! All local threads have private invocation state. We only change the
//! running continuation between traps. A synchronous request which parks
//! retains its reply ID until the provider completes it or reports an error.
use super::*;
mod completion;
mod parallel;
pub(super) use parallel::{
    after_process, before_process, delivery_revision, empty_delivery, ready,
};
pub(super) mod web;
pub(super) use completion::managed;

const LIMIT: usize = 64;
const PREPARED: u64 = 1;
const STARTED: u64 = 2;
const EXITING: u64 = 3;
const EXITED: u64 = 4;
const REAPED: u64 = 5;

struct Thread {
    task: u64,
    parent: u64,
    creator: u64,
    launch_version: (u64, u64),
    info: [u64; 8],
    state: u64,
    frame: Frame,
    signal: Option<Frame>,
    pending: u64,
}
impl Thread {
    const fn new() -> Self {
        Self {
            task: 0,
            parent: 0,
            creator: 0,
            launch_version: (0, 0),
            info: [0; 8],
            state: 0,
            frame: Frame::new(0, 0),
            signal: None,
            pending: 0,
        }
    }
}
static THREADS: [Mutex<Thread>; LIMIT] = [const { Mutex::new(Thread::new()) }; LIMIT];
static CHANNELS: [Mutex<Option<Endpoint>>; LIMIT] = [const { Mutex::new(None) }; LIMIT];
static CURRENT: AtomicU64 = AtomicU64::new(1);
static PID: AtomicU64 = AtomicU64::new(1);
pub(super) fn pid() -> u64 {
    PID.load(Ordering::Relaxed)
}
static LAST: AtomicU64 = AtomicU64::new(1);

pub(super) fn current() -> u64 {
    CURRENT.load(Ordering::Relaxed)
}
fn thread(tid: u64) -> MutexGuard<'static, Thread> {
    THREADS[(tid - 1) as usize].lock()
}
pub(super) fn logical(slot: u64) -> u64 {
    thread(slot).info[0]
}
fn slot_for(id: u64) -> Option<u64> {
    (1..=0x3fff_fffe)
        .contains(&id)
        .then(|| 1 + (id - 1) % LIMIT as u64)
}
pub(super) fn resolve(id: u64) -> Option<u64> {
    let slot = slot_for(id)?;
    let t = thread(slot);
    (t.task == pid() && t.info[0] == id).then_some(slot)
}
pub(super) fn endpoint(tid: u64) -> MutexGuard<'static, Option<Endpoint>> {
    CHANNELS[(tid - 1) as usize].lock()
}

fn retire_endpoint(slot: u64) {
    if let Some(ep) = endpoint(slot).as_mut() {
        ep.pair
            .retire_application()
            .unwrap_or_else(|_| fail("native endpoint retirement"));
    }
}

pub(super) fn authorize(mut pair: Pair<'static>) -> Result<Pair<'static>> {
    if PROCESS
        .get()
        .is_some_and(|app| app.policy.identity_endpoint)
    {
        pair.bind_data().map_err(|_| "native identity endpoint")?;
    }
    Ok(pair)
}

#[inline(never)]
pub(super) fn install(tid: u64, mapping: Mapping, seq: u64, epoch: u64) -> Result<()> {
    static STORAGE: [Mutex<(Space<16>, u64)>; LIMIT] =
        [const { Mutex::new((Space::new(1), 0)) }; LIMIT];
    let (space, replies) = MutexGuard::leak(
        STORAGE[(tid - 1) as usize]
            .try_lock()
            .ok_or("repeat native start")?,
    );
    *space = UserRole::Sender
        .space()
        .map_err(|_| "native caller space")?;
    let pair = Pair::application(space, replies, tid, seq, epoch).map_err(|_| "native endpoint")?;
    *endpoint(tid) = Some(Endpoint {
        mapping,
        pair: authorize(pair)?,
    });
    Ok(())
}

// Keep large per-endpoint temporaries out of the ordinary creation path.
#[inline(never)]
fn renew(slot: u64, epoch: u64, mapping: Mapping) -> Result<()> {
    let mut guard = endpoint(slot);
    let Endpoint { pair, .. } = guard.take().ok_or("missing stopped endpoint")?;
    let pair = pair.reopen(epoch).map_err(|_| "thread endpoint renewal")?;
    *guard = Some(Endpoint {
        mapping,
        pair: authorize(pair)?,
    });
    Ok(())
}

fn prepare(
    app: &Process,
    mem: &mut Address,
    image: process::Image,
    sequence: u64,
    req: [u64; 5],
) -> Result<[u64; 8]> {
    if thread(current()).state != STARTED {
        return Err("creator retiring");
    }
    let [entry, arg, base, bytes, flags] = req;
    if let Some(limit) = app.policy.thread_limit {
        // Charge stopped preparations too. They already own IPC windows.
        let occupied = (1..=LAST.load(Ordering::Relaxed))
            .filter(|&slot| {
                let t = thread(slot);
                t.task == pid() && (PREPARED..REAPED).contains(&t.state)
            })
            .count();
        if occupied >= limit {
            return Err("thread capacity");
        }
    }
    let top = base.checked_add(bytes).ok_or("thread stack")? & !15;
    if image.thread_entry == 0
        || !mem.permits(entry, 1, 4)
        || bytes < 2048
        || top <= base
        || base % 16 != 0
        || !mem.permits(base, bytes, 2)
        || arg % 8 != 0
        || !mem.permits(arg, 8, 1)
        || flags as u32 != 0
        || !matches!(flags >> 32, 2 | 3)
        || (base..top).contains(&arg)
    {
        return Err("thread preparation");
    }
    let mut tp = 0u64;
    // SAFETY: The readable initializer is pinned. Always validate the
    // copied TLS address, even when the initializer changes concurrently.
    unsafe { access::transfer(mem.alias(arg), core::ptr::addr_of_mut!(tp) as u64, 8) }
    if tp == 0 || !mem.permits(tp - 1, 1, 2) {
        return Err("thread TLS");
    }
    let last = LAST.load(Ordering::Relaxed);
    let mut reuse = None;
    for t in 1..=last {
        let other = thread(t);
        if other.task == pid() && other.task != t && other.state == REAPED && reuse.is_none() {
            reuse = Some((t, other.info[0] + LIMIT as u64));
        }
        let [_, _, _, _, _, _, start, size] = other.info;
        if other.task == pid()
            && matches!(other.state, PREPARED..=EXITING)
            && base < start + size
            && base + bytes > start
        {
            return Err("overlapping thread stack");
        }
    }
    let (slot, id) = reuse.unwrap_or((last + 1, last + 1));
    if slot > LIMIT as u64 || id > 0x3fff_fffe {
        return Err("thread capacity");
    }
    let rx = 0x80000 + (slot - 2) * 12 * PAGE;
    if reuse.is_some() {
        let window = 1 + (id - 1) / LIMIT as u64;
        let binding = [0x131425547, 64, id, 1, SEND_HANDLE, rx, window, image.epoch];
        // A successful exec has discarded all of the previous image's
        // window pages. The endpoint allocation itself survives exec.
        let mapping = if mem.permits(rx, 1, 1) {
            mem.renew_window(rx, app.boot, binding)?;
            Mapping {
                root: mem.root,
                rx: mem.alias(rx),
                tx: mem.alias(rx + 4 * PAGE),
            }
        } else {
            launch::window(mem, app.boot, id, rx, image.epoch, window)?
        };
        renew(slot, window, mapping)?;
    } else {
        let mapping = launch::window(mem, app.boot, id, rx, image.epoch, 1)?;
        install(slot, mapping, 0, 1)?;
    }
    let info = [
        id,
        id | (flags & 0xffff_ffff_0000_0000),
        entry,
        arg,
        rx + 8 * PAGE,
        tp,
        base,
        bytes,
    ];
    let mut child = thread(slot);
    *child = Thread::new();
    completion::reset(slot);
    child.launch_version = (image.epoch, sequence);
    child.task = pid();
    child.parent = thread(current()).parent;
    child.creator = logical(current());
    child.info = info;
    child.frame = entry_frame(image.thread_entry, top, [GNA, image.len, SEND_HANDLE, rx]);
    if app.go_runtime && app.root.get(b"etc/glenda/web-move").is_ok() {
        context::baseline(&mut child.frame);
    }
    child.state = PREPARED;
    LAST.store(last.max(slot), Ordering::Relaxed);
    log(format_args!(
        "GLENDA:THREAD prepared tid={id} stack={base:#x} size={bytes} rx={rx:#x}"
    ));
    Ok(info)
}

fn output<const N: usize>(app: &Process, va: u64, data: [u64; N]) -> u64 {
    if va % 8 != 0 || !app.service.owns(va, (N * 8) as u64) {
        return errno(14);
    }
    // SAFETY: Checked private execution-module loan with no other writer.
    unsafe {
        (va as *mut [u64; N]).write(data);
    }
    0
}

// A stopped preparation is bound to one image, loader sequence and
// immutable GUB. Never infer a valid launch solely from the slot number.
fn valid_start(t: &Thread, mem: &Address, image: process::Image, sequence: Option<u64>) -> bool {
    let [id, _, entry, arg, binding, tp, base, size] = t.info;
    if sequence != Some(t.launch_version.1)
        || image.epoch != t.launch_version.0
        || t.frame.pc != image.thread_entry
        || !mem.permits(entry, 1, 4)
        || !mem.permits(base, size, 2)
        || !mem.permits(binding, 64, 1)
        || !mem.permits(arg, 8, 1)
        || tp == 0
        || !mem.permits(tp - 1, 1, 2)
    {
        return false;
    }
    let mut current_tp = 0u64;
    let mut gub = [0u64; 8];
    // SAFETY: The address guard pins both verified ranges. The GUB is
    // read-only to the user and the TLS initializer is sampled anew.
    unsafe {
        access::transfer(
            mem.alias(arg),
            core::ptr::addr_of_mut!(current_tp) as u64,
            8,
        );
        access::transfer(mem.alias(binding), gub.as_mut_ptr() as u64, 64);
    }
    current_tp == tp
        && gub
            == [
                0x131425547,
                64,
                id,
                1,
                SEND_HANDLE,
                binding - 8 * PAGE,
                1 + (id - 1) / LIMIT as u64,
                image.epoch,
            ]
}

// A user stack and the thread-pointer anchor remain live through physical
// departure. The allocator may reclaim them once join or detach wins.
pub(super) fn pinned(start: u64, end: u64) -> bool {
    (1..=LAST.load(Ordering::Relaxed)).any(|slot| {
        let t = thread(slot);
        if t.task != pid() || !(PREPARED..=EXITED).contains(&t.state) {
            return false;
        }
        let [_, _, _, arg, _, tp, base, size] = t.info;
        start < base + size && end > base
            || tp > start && tp <= end
            || t.state == PREPARED && start < arg + 8 && end > arg
    })
}

pub(super) fn request(
    app: &Process,
    mem: &mut Address,
    image: process::Image,
    sequence: Option<u64>,
    op: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
) -> u64 {
    let me = current();
    let last = LAST.load(Ordering::Relaxed);
    match op {
        13 if c | d == 0
            && a % 8 == 0
            && b % 8 == 0
            && app.service.owns(a, 40)
            && app.service.owns(b, 64) =>
        {
            // SAFETY: Snapshot only the checked, stopped adapter's loan.
            let req = unsafe { (a as *const [u64; 5]).read() };
            let Some(sequence) = sequence else {
                return errno(16);
            };
            match prepare(app, mem, image, sequence, req) {
                Ok(info) => output(app, b, info),
                Err(e) => {
                    log(format_args!("native thread: {e}"));
                    errno(if e == "thread capacity" { 11 } else { 22 })
                }
            }
        }
        14 | 15 if b | c | d == 0 => {
            let Some(slot) = resolve(a) else {
                return errno(116);
            };
            let creator = logical(me);
            let mut t = thread(slot);
            if t.state != PREPARED || creator != t.creator {
                return errno(116);
            }
            if op == 14 {
                if thread(me).state != STARTED || !valid_start(&t, mem, image, sequence) {
                    return errno(116);
                }
                if app.providers
                    && let Err(e) = resident::thread(slot)
                {
                    return e as u64;
                }
                t.state = STARTED;
                parallel::created(slot);
                log(format_args!("GLENDA:THREAD started tid={a}"));
            } else {
                retire_endpoint(slot);
                t.state = REAPED;
            }
            0
        }
        16 if b | c | d == 0 => {
            let mut t = thread(me);
            if t.state == EXITING {
                if !completion::matches(me, a) {
                    return errno(116);
                }
            } else if t.state == STARTED {
                completion::record_result(me, a);
                t.state = EXITING;
            } else {
                return errno(116);
            }
            drop(t);
            u64::from(!(1..=last).any(|id| {
                let t = thread(id);
                t.task == pid() && t.state == STARTED
            }))
        }
        17 if d == 0 => {
            let Some(slot) = slot_for(a) else {
                return errno(116);
            };
            let t = thread(slot);
            if t.task != pid() {
                return errno(13);
            }
            if a != t.info[0] {
                if c == 0 && a < t.info[0] {
                    return output(app, b, [REAPED, a, 1]);
                }
                return errno(116);
            }
            if c == 1 && slot == me {
                let mut info = t.info;
                info[1] &= !(4 << 32);
                output(app, b, info)
            } else if c == 0 {
                output(
                    app,
                    b,
                    [t.state | (t.info[1] & 0xffff_ffff_0000_0000), a, 1],
                )
            } else {
                errno(13)
            }
        }
        _ => errno(22),
    }
}

pub(super) fn park(reply: u64) {
    let mut t = thread(current());
    if t.pending != 0 {
        fail("duplicate blocking reply");
    }
    t.pending = reply;
}

fn wake(app: &Process, tid: u64, id: u64) -> bool {
    if app.go_runtime
        && let Some(done) = managed::web::wake(app, tid, id)
    {
        return done;
    }
    if managed::owns(app, thread(tid).task) {
        // Only the app's authenticated provider can settle this entry.
        return false;
    }
    let Some(result) = resident::poll(tid) else {
        return false;
    };
    let mut ep = endpoint(tid);
    let Endpoint { mapping, pair } = ep.as_mut().unwrap_or_else(|| fail("native wait endpoint"));
    let tail = pair.cursors().2;
    let (err, value) = if result < 0 {
        (result.unsigned_abs(), 0)
    } else {
        (0, result as u64)
    };
    let reply = Request {
        number: INVOKE,
        handle: RECEIVE_HANDLE,
        method: 0x602,
        args: [id, err, value, 0],
    };
    let mut scratch = Inbox([0; 1024]);
    if pair
        .invoke(
            app.boot,
            UserRole::Receiver,
            reply,
            machine::ticks(),
            &mut scratch,
        )
        .0
        != 0
    {
        fail("native wait completion");
    }
    mapping.publish(pair, tail);
    thread(tid).pending = 0;
    if crate::platform::show_details() && OPERATIONS.load(Ordering::Relaxed) < 3000 {
        log(format_args!(
            "native wake tid={} reply={id} result={result}",
            logical(tid)
        ));
    }
    true
}

// A blocking Take owns one reply. Its completion does not consume the
// already admitted FIFO suffix. Continue under the selected task's bank,
// after wake published that reply and before issuing another user permit.
fn resume_batch(app: &Process, slot: u64) -> bool {
    let mut ep = endpoint(slot);
    let Endpoint { mapping, pair } = ep.as_mut().unwrap_or_else(|| fail("native batch endpoint"));
    let (head, _, tail, _) = pair.cursors();
    if head != tail {
        service_queue(app, pair, true, None);
        mapping.publish(pair, tail);
    }
    !waiting(slot)
}

// Invoke only after the 32-word user service call has returned. The
// lifecycle record is constructed entirely from authenticated kernel state.
pub(super) fn retire_receipts(tid: u64) {
    let Some(app) = PROCESS.get() else { return };
    if app.go_runtime && !app.go_smp || !app.providers {
        return;
    }
    let image = process::meta();
    app.service
        .call(&mut [pid(), tid, image.epoch, image.client])
        .unwrap_or_else(|e| fail(e));
}

pub(super) fn stop(status: u64) {
    let me = current();
    let owner = logical(me);
    completion::abandon_owner(pid(), owner);
    resident::retire(me);
    retire_receipts(owner);
    thread(me).state = EXITED;
    completion::publish(me);
    for id in 1..=LAST.load(Ordering::Relaxed) {
        let mut t = thread(id);
        if t.task == pid() && t.state == PREPARED && t.creator == owner {
            retire_endpoint(id);
            t.state = REAPED;
        }
    }
    log(format_args!(
        "GLENDA:THREAD exit tid={owner} status={status}"
    ));
    if !(1..=LAST.load(Ordering::Relaxed)).any(|id| {
        let t = thread(id);
        t.task == pid() && matches!(t.state, STARTED | EXITING)
    }) {
        EXIT.store(status as u32 as u64, Ordering::Release);
    }
}

pub(super) fn signals(app: &Process, frame: &mut Frame) {
    if !app.providers {
        return;
    }
    let me = current();
    let mut t = thread(me);
    if resident::returning(me) {
        *frame = t
            .signal
            .take()
            .unwrap_or_else(|| fail("missing signal continuation"));
    }
    if t.signal.is_some() || t.state != STARTED {
        return;
    }
    let Some(args) = resident::delivery(me, t.info[0]) else {
        return;
    };
    if args[1] == 0 {
        // Keep signalled deaths distinct from an ordinary _exit(128+sig).
        EXIT.store(SIGNAL_EXIT | (args[0] & 127), Ordering::Release);
        return;
    }
    if args[1] == 1 {
        return;
    }
    let sp = frame.sp().saturating_sub(128) & !15;
    let active = process::active();
    let task = active.as_ref().unwrap();
    let mem = &task.address;
    if task.image.signal_entry == 0
        || !mem.permits(args[1], 1, 4)
        || !mem.permits(sp.saturating_sub(16), 16, 2)
    {
        fail("native signal continuation");
    }
    t.signal = Some(*frame);
    let [a, b, c, ..] = machine::INPUTS;
    log(format_args!(
        "GLENDA:SIGNAL pid={} tid={} sig={} sender={}",
        pid(),
        t.info[0],
        args[0],
        args[3]
    ));
    frame.pc = task.image.signal_entry;
    frame.regs[machine::USER_SP] = sp;
    [
        frame.regs[a],
        frame.regs[b],
        frame.regs[c],
        frame.regs[machine::START_RX],
    ] = args;
}

fn schedule(app: &Process, frame: &mut Frame) -> Result<()> {
    let me = current();
    thread(me).frame = *frame;
    let last = LAST.load(Ordering::Relaxed);
    loop {
        for offset in 0..last {
            let next = (me + offset) % last + 1;
            let (state, id) = {
                let t = thread(next);
                (t.state, t.pending)
            };
            if !matches!(state, STARTED | EXITING) {
                continue;
            }
            if id != 0 && !wake(app, next, id) {
                continue;
            }
            let t = thread(next);
            if !managed::owns(app, t.task) {
                resident::bind(t.task, next, t.parent)?;
            } else {
                managed::dispatching(t.frame.pc);
            }
            CURRENT.store(next, Ordering::Relaxed);
            if PID.swap(t.task, Ordering::Relaxed) != t.task {
                memory::detach();
                machine::publish_user(process::root());
            }
            *frame = t.frame;
            drop(t);
            if id != 0 && !resume_batch(app, next) {
                continue;
            }
            return Ok(());
        }
        core::hint::spin_loop();
    }
}

const SIGNAL_EXIT: u64 = 1 << 32;

pub(super) fn run(app: &Process, mut frame: Frame, root: u64) -> Result<()> {
    {
        let mut first = thread(1);
        first.task = 1;
        first.state = STARTED;
        first.info = [1, 1, 0, 0, BINDING, INITIAL_TP, SP - (2 << 20), 2 << 20];
    }
    // The verifier has already checked either the static startup contract
    // or the signed interpreter. Managed handoff still has a single owner.
    if app.providers
        && (app.go_smp || !app.go_runtime && process::meta().unix)
        && crate::smp::native::available()
    {
        thread(1).frame = frame;
        memory::detach();
        crate::smp::native::start(parallel::worker);
    }
    machine::publish_user(root);
    let mut armed = false;
    loop {
        if !armed && LAST.load(Ordering::Relaxed) > 1 {
            machine::arm_timer(machine::ticks() + app.boot.clock_hz() / 100)?;
            armed = true;
        }
        // SAFETY: The boot CPU has exclusive control of this stopped
        // thread and its private translations until it traps again.
        let active_root = process::root();
        let yield_now = match unsafe { crate::tasks::run(&mut frame, active_root) } {
            Trap::Syscall => dispatch(app, &mut frame, None),
            Trap::Timer => {
                armed = false;
                true
            }
            fault => {
                log(format_args!(
                    "native fault tid={} pc={:#x} sp={:#x} {fault:?}",
                    logical(current()),
                    frame.pc,
                    frame.sp()
                ));
                let sig = if matches!(fault, Trap::Fault { .. }) {
                    11
                } else {
                    4
                };
                EXIT.store(SIGNAL_EXIT | sig, Ordering::Release);
                true
            }
        };
        let status = EXIT.swap(u64::MAX, Ordering::AcqRel);
        if status != u64::MAX {
            if let Some(status) = reap(app, status) {
                finish(status);
            }
            schedule(app, &mut frame)?;
            continue;
        }
        if process::commit(&mut frame)? {
            continue;
        }
        if yield_now && thread(current()).state != EXITING {
            schedule(app, &mut frame)?;
        }
    }
}

fn reap(app: &Process, status: u64) -> Option<u64> {
    let dead = pid();
    managed::web::exited(dead);
    let (status, wait) = if status & SIGNAL_EXIT != 0 {
        let sig = status & 127;
        (128 + sig, sig)
    } else {
        (status, (status & 255) << 8)
    };
    let sample = parallel::sampling();
    let stamp = || if sample { machine::ticks() } else { 0 };
    let [mut retired, mut closed, mut process] = [0; 3];
    if managed::owns(app, dead) {
        managed::exited(status);
    } else {
        [retired, closed, process] = resident::exit(dead, wait as i32, stamp);
    }
    let before = stamp();
    let mut receipts = 0;
    for id in 1..=LAST.load(Ordering::Relaxed) {
        let mut t = thread(id);
        if t.task == dead {
            if matches!(t.state, STARTED | EXITING) {
                let start = stamp();
                retire_receipts(t.info[0]);
                receipts += stamp().saturating_sub(start);
            }
            retire_endpoint(id);
            parallel::withdraw(id);
            completion::reset(id);
            t.state = REAPED;
            t.pending = 0;
            t.signal = None;
            *endpoint(id) = None;
        }
    }
    if sample {
        let endpoints = stamp().saturating_sub(before).saturating_sub(receipts);
        log(format_args!(
            "GLENDA:NATIVE_REAP pid={dead} threads={retired} files={closed} process={process} receipts={receipts} endpoints={endpoints}"
        ));
    }
    log(format_args!(
        "GLENDA:PROCESS exit pid={dead} status={status} wait={wait}"
    ));
    if dead == 1 {
        return Some(status);
    }
    drop(process::task(dead).take());
    managed::web::detached(dead);
    if managed::owns(app, dead) {
        managed::release();
    }
    None
}

pub(super) fn reset(tid: u64) {
    // exec has verified there is only one registered thread. Old stopped
    // preparations and unclaimed exits no longer belong to this image.
    for slot in 1..=LAST.load(Ordering::Relaxed) {
        let mut old = thread(slot);
        if old.task == pid() {
            if slot != tid {
                if matches!(old.state, STARTED | EXITING) {
                    fail("Native exec with live sibling")
                }
                retire_endpoint(slot);
                old.state = REAPED;
            }
            completion::reset(slot);
        }
    }
    let mut t = thread(tid);
    t.state = STARTED;
    let logical = t.info[0];
    t.info = [
        logical,
        logical,
        0,
        0,
        BINDING,
        INITIAL_TP,
        SP - (2 << 20),
        2 << 20,
    ];
    t.signal = None;
    t.pending = 0;
}

static CHILD: AtomicU64 = AtomicU64::new(0);

/// Fork is admitted only at a synchronous, single-record native call. No
/// new thread runs until descriptor inheritance and both replies commit.
pub(super) fn fork() -> u64 {
    let me = current();
    let last = LAST.load(Ordering::Relaxed);
    if last >= LIMIT as u64 || CHILD.load(Ordering::Relaxed) != 0 {
        return errno(11);
    }
    let id = last + 1;
    let mut info = thread(me).info;
    let rx = info[4] - 8 * PAGE;
    let mut source = process::active();
    let Some(parent) = source.as_mut() else {
        return errno(3);
    };
    if parent.objects.busy()
        || (1..=last).any(|tid| {
            let t = thread(tid);
            t.task == pid() && matches!(t.state, PREPARED | EXITING)
        })
    {
        return errno(11);
    }
    if !parent.address.permits(rx, 256, 1) {
        return errno(14);
    }
    // SAFETY: This is the caller's pinned, read-only native RX window.
    let ring = unsafe { core::slice::from_raw_parts(parent.address.alias(rx) as *const u8, 256) };
    let epoch = read(ring, 24);
    let seq = read(ring, 64);
    if seq != read(ring, 72) || seq != read(ring, 128) || seq == u64::MAX {
        return errno(16);
    }
    let mut image = parent.image;
    image.client = process::client(id, image.epoch);
    let copied = parent.address.fork(info[4], id, image.client);
    machine::publish_user(parent.address.root);
    let address = match copied {
        Ok(x) => x,
        Err(e) => {
            log(format_args!("native fork: {e}"));
            return errno(12);
        }
    };
    let mapping = Mapping {
        root: address.root,
        rx: address.alias(rx),
        tx: address.alias(rx + 4 * PAGE),
    };
    if let Err(e) = resident::fork(id, id) {
        drop(address);
        machine::publish_user(parent.address.root);
        return e as u64;
    }
    install(id, mapping, seq, epoch).unwrap_or_else(|e| fail(e));
    let task = process::Task {
        address,
        image,
        objects: parent.objects,
    };
    *process::task(id) = Some(task);
    drop(source);
    info[0] = id;
    info[1] = id;
    let mut child = thread(id);
    child.task = id;
    child.parent = pid();
    child.info = info;
    child.state = PREPARED;
    LAST.store(id, Ordering::Relaxed);
    CHILD.store(id, Ordering::Release);
    log(format_args!(
        "GLENDA:FORK parent={} child={id} tid={} image={} client={}",
        pid(),
        logical(me),
        image.epoch,
        image.client
    ));
    id
}

pub(super) fn resume_child(app: &Process, req: Request, frame: &Frame) -> Result<()> {
    let id = CHILD.swap(0, Ordering::AcqRel);
    if id == 0 {
        return Ok(());
    }
    let mut child = thread(id);
    let mut channel = endpoint(id);
    let Endpoint { mapping, pair } = channel.as_mut().ok_or("child channel")?;
    let now = machine::ticks();
    let previous = pair.cursors().2;
    if req.args[2] != 1 || mapping.submit(app, pair, req, now) != Reply(0, 1, previous + 1) {
        return Err("fork submit");
    }
    let mut inbox = Inbox([0; 1024]);
    let request = Request {
        number: INVOKE,
        handle: RECEIVE_HANDLE,
        method: 0x601,
        args: [1, 0, 0, 0],
    };
    if pair
        .invoke(app.boot, UserRole::Receiver, request, now, &mut inbox)
        .0
        != 0
    {
        return Err("fork accept");
    }
    let msg = &inbox.0[32..160];
    if read(msg, 32) as u32 != 2 || read(msg, 64) != 3 {
        return Err("fork child request");
    }
    let reply = Request {
        number: INVOKE,
        handle: RECEIVE_HANDLE,
        method: 0x602,
        args: [read(msg, 0), 0, 0, 0],
    };
    if pair
        .invoke(app.boot, UserRole::Receiver, reply, now, &mut inbox)
        .0
        != 0
    {
        return Err("fork reply");
    }
    mapping.publish(pair, previous);
    child.frame = *frame;
    child.state = STARTED;
    parallel::created(id);
    Ok(())
}

// A local execution reserved by the signed cluster program. It has a
// distinct address space and endpoint but no implicit Unix identity.
const SUSPENDED: u64 = 6;

pub(super) fn attach(mapping: Mapping, frame: Frame, epoch: u64, stopped: bool) -> Result<()> {
    if LAST.load(Ordering::Relaxed) != 1 || pid() != 1 || current() != 1 {
        return Err("native application slot");
    }
    install(2, mapping, 0, epoch)?;
    let mut t = thread(2);
    t.frame = frame;
    t.info = [2, 2, 0, 0, BINDING, INITIAL_TP, SP - (2 << 20), 2 << 20];
    t.task = 2;
    t.parent = 1;
    t.state = if stopped { SUSPENDED } else { STARTED };
    LAST.store(2, Ordering::Relaxed);
    Ok(())
}

pub(super) fn waiting(tid: u64) -> bool {
    thread(tid).pending != 0
}

pub(super) fn complete_application(id: u64) -> Result<()> {
    complete_pending(2, 2, id)
}
pub(super) fn complete_pending(slot: u64, task: u64, id: u64) -> Result<()> {
    let mut t = thread(slot);
    if id == 0 || t.pending != id || t.task != task || t.state != STARTED {
        return Err("stale application reply");
    }
    t.pending = 0;
    Ok(())
}

// The current application can enter this state only at its registered
// Invoke continuation. schedule() saves the frame before dispatching PID 1.
pub(super) fn suspend_application() -> bool {
    if current() != 2 {
        return false;
    }
    let mut t = thread(2);
    if t.task != 2 || t.pending != 0 || t.state != STARTED || t.signal.is_some() {
        return false;
    }
    t.state = SUSPENDED;
    true
}

fn stopped_application() -> Result<MutexGuard<'static, Thread>> {
    let t = thread(2);
    if current() != 1 || t.task != 2 || t.state != SUSPENDED || t.pending != 0 || t.signal.is_some()
    {
        return Err("application not stopped");
    }
    Ok(t)
}

pub(super) fn capture() -> Result<Frame> {
    Ok(stopped_application()?.frame)
}
pub(super) fn stage(frame: Frame) -> Result<()> {
    stopped_application()?.frame = frame;
    Ok(())
}
pub(super) fn release() -> Result<()> {
    stopped_application()?.state = STARTED;
    Ok(())
}
pub(super) fn retire() -> Result<()> {
    let mut t = stopped_application()?;
    t.state = REAPED;
    *endpoint(2) = None;
    Ok(())
}

/// Select a parked caller for a local, synchronous, nonblocking operation.
/// No user instruction executes here. Copies use checked kernel aliases.
pub(super) fn as_caller<T>(id: u64, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let (task, parent) = {
        let t = thread(id);
        if t.pending == 0 || t.state != STARTED {
            return Err("caller no longer parked");
        }
        (t.task, t.parent)
    };
    let save = current();
    let old = pid();
    resident::bind(task, id, parent)?;
    CURRENT.store(id, Ordering::Relaxed);
    PID.store(task, Ordering::Relaxed);
    let result = f();
    CURRENT.store(save, Ordering::Relaxed);
    PID.store(old, Ordering::Relaxed);
    resident::bind(old, save, thread(save).parent)?;
    result
}
