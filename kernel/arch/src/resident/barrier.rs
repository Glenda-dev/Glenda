//! A FLUSH owns no volume pages. Writes borrow one proven pinned range
//! until join. Both ext4 and raw volume aliases enter volume() first.
//! The storage service retains its ordered
//! journal cursor until the associated driver reservation is joined.
//! All pending metadata is accessed by POLICY. The independent worker
//! receives just the device generation and a non-reentrant BLK stack.
mod commit;
use super::*;
use crate::resident::block_irq as runtime;
use core::sync::atomic::Ordering::{AcqRel, Acquire, Release};

pub(super) const CLEAN: u64 = 0x31464c47;
pub(super) const JOURNAL: u64 = 0x32464c47;
const RESUME: u64 = 0x33464c47;
pub(super) const HOME: u64 = 0x35464c47;
pub(super) const COMMIT: u64 = 0x34464c47;
// PROOF is accessed only under POLICY. The worker receives a single
// immutable offset published before DEVICE_GENERATION, never a user loan.
static PROOF: Mutex<Option<commit::Proof>> = Mutex::new(None);
static DEVICE_LENGTH: AtomicU64 = AtomicU64::new(0);
static DEVICE_OFFSET: AtomicU64 = AtomicU64::new(0);
static DEVICE_GENERATION: AtomicU64 = AtomicU64::new(0);
static BROKEN: AtomicU64 = AtomicU64::new(0);
static LEASE: AtomicU64 = AtomicU64::new(0);
static REQUESTER: AtomicU64 = AtomicU64::new(0);
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
// The device has one ordered cursor. A terminal result occupies only
// its caller's context slot, so later issuers need not wait for that
// thread to be scheduled. POLICY serializes transitions between the two.
static COMPLETED: Mutex<[Option<Pending>; SLOTS]> = Mutex::new([const { None }; SLOTS]);
struct Pending {
    id: u64,
    slot: u64,
    tid: u64,
    generation: u64,
    begin: u64,
    issue: u64,
    phase: u64,
    offset: u64,
    length: u64,
    turns: u64,
    lease: u64,
    peers: u64,
    overlap: u64,
    status: Option<i64>,
}

pub(super) fn control(host: &Host, op: u64, tid: u64, id: u64, nonblocking: u64) -> Reply {
    if (nonblocking != 0 && (op != 2 || nonblocking != 1))
        || tid == 0
        || host.owner.load(Relaxed) != ENV
    {
        return Err(-22);
    }
    let slot = host.slot.load(Relaxed) as usize;
    if runtime::current().is_none()
        || !(1..SLOTS).contains(&slot)
        || CONTEXTS.lock()[slot].identity[0] != tid
    {
        return Err(-116);
    }
    let owns = |p: &Pending| {
        p.slot == slot as u64
            && p.tid == tid
            && p.id == id
            && p.generation == host.generation.load(Relaxed)
    };
    match op {
        1 if id == 0 => {
            if COMPLETED.lock()[slot].is_some()
                || PENDING
                    .lock()
                    .as_ref()
                    .is_some_and(|p| p.slot == slot as u64)
            {
                return Err(-16);
            }
            REQUESTER.store(tid, Relaxed);
            let r = host.checkpoint_mode(false, CLEAN);
            REQUESTER.store(0, Relaxed);
            r
        }
        2 if id != 0 => {
            if COMPLETED.lock()[slot].as_ref().is_some_and(owns) {
                return collect(host, slot, false);
            }
            if !PENDING.lock().as_ref().is_some_and(owns) {
                return Err(-116);
            }
            if nonblocking == 1 && !parallel::io::ready(id) {
                return Ok(id);
            }
            collect(host, slot, false)
        }
        _ => Err(-22),
    }
}

pub(super) fn start() {
    if runtime::track_writes() {
        *PROOF.lock() = Some(commit::Proof::default());
    }
}

pub(super) fn observe(host: &Host, offset: u64, length: u64) -> bool {
    !runtime::track_writes()
        || PROOF
            .lock()
            .as_mut()
            .is_none_or(|p| p.record(host.layout.volume, offset, length))
}

pub(super) fn begin(host: &Host, issue: u64, phase: u64, offset: u64, length: u64) -> i64 {
    if length != 0 && phase == 4 {
        if !runtime::writeback() || host.layout.volume % (8 * PAGE) != 0 {
            return -13;
        }
        // SAFETY: POLICY is running the storage gate on the service root.
        // The resident bitmap remains frozen from staging through flush 5.
        let bits = unsafe {
            core::slice::from_raw_parts(
                DIRTY as *const u8,
                (host.layout.volume / (8 * PAGE)) as usize,
            )
        };
        if !PROOF
            .lock()
            .as_mut()
            .is_some_and(|p| p.take_home(bits, offset, length))
        {
            return -13;
        }
    } else if length != 0 {
        if !runtime::may_write(phase)
            || !PROOF.lock().as_mut().is_some_and(|p| p.take(phase, offset))
        {
            return -13;
        }
    } else if runtime::track_writes() {
        let mut proof = PROOF.lock();
        if phase != 0 && !proof.as_mut().is_some_and(|p| p.seal(phase)) {
            return -13;
        }
        if phase == 0 {
            *proof = None;
        }
    }
    let Some(cpu) = runtime::current() else {
        return -13;
    };
    let generation = host.generation.load(Relaxed);
    let tid = REQUESTER.load(Relaxed);
    if !runtime::asynchronous()
        || generation == 0
        || tid == 0
        || PENDING.lock().is_some()
        || host.owner.load(Relaxed) != 5
        || host.entries[BLK as usize] == 0
        || host.active.load(Relaxed) & (1 << 5 | 1 << ENV) != (1 << 5 | 1 << ENV)
        || host.active.fetch_or(1 << BLK, AcqRel) & (1 << BLK) != 0
    {
        return -13;
    }
    DEVICE_LENGTH.store(length, Relaxed);
    DEVICE_OFFSET.store(offset, Relaxed);
    DEVICE_GENERATION.store(generation, Release);
    runtime::snapshot();
    let id = if length == 0 {
        parallel::io::flush(cpu)
    } else {
        parallel::io::write(cpu, offset, length)
    };
    if id <= 0 {
        if runtime::track_writes() && (id < 0 || phase == 5 && length == 0) {
            *PROOF.lock() = None;
        }
        if id < 0 {
            freeze();
        }
        release(host);
        return id;
    }
    *PENDING.lock() = Some(Pending {
        id: id as u64,
        slot: host.slot.load(Relaxed),
        tid,
        generation,
        begin: 0,
        issue,
        phase,
        offset,
        length,
        turns: 0,
        lease: LEASE.load(Relaxed),
        peers: 0,
        overlap: 0,
        status: None,
    });
    id
}

pub(super) fn driver(host: &Host, op: u64, off: u64, tag: u64) -> Option<i64> {
    let generation = DEVICE_GENERATION.load(Acquire);
    if generation == 0 {
        return None;
    }
    let length = DEVICE_LENGTH.load(Relaxed);
    let expected = DEVICE_OFFSET.load(Relaxed);
    if off != expected
        || (op, tag & 65535)
            != if length == 0 {
                (6, 0)
            } else {
                (5, length / 512)
            }
        || host.active.load(Acquire) & (1 << BLK) == 0
        || host.generation.load(Relaxed) != generation
    {
        return Some(-13);
    }
    let trace = op == 5 && io_trace::enabled();
    let entry = if trace { machine::ticks() } else { 0 };
    // SAFETY: begin reserved the BLK stack and private control word before
    // publishing the job. This leaf never reads or writes the ENV owner,
    // task registers, storage stack, user loan or dirty map. DMA may only
    // read the proven range while all volume access is gated.
    let call = crate::hardware::block(QUEUE, DEVICE, off | 1, generation);
    let result = unsafe {
        (DEVICE as *mut u64).add(2).write(tag);
        glenda_leaf_call(
            host.entries[BLK as usize],
            control_bank(),
            op,
            call.as_ptr() as u64,
        )
    } as i64;
    if trace {
        io_trace::write(tag, off, entry, result);
    }
    Some(result)
}

fn control_bank() -> u64 {
    super::control(BLK) + STRIDE - PAGE
}

fn release(host: &Host) {
    runtime::report();
    DEVICE_GENERATION.store(0, Release);
    if host.active.fetch_and(!(1 << BLK), AcqRel) & (1 << BLK) == 0 {
        fail("missing device lease")
    }
}

pub(super) fn publish(host: &Host, start: u64, id: u64) -> Reply {
    let mut pending = PENDING.lock();
    let p = pending
        .as_mut()
        .filter(|p| p.id == id && p.slot == host.slot.load(Relaxed))
        .unwrap_or_else(|| fail("unowned storage continuation"));
    p.begin = start;
    if p.length != 0 && p.phase == 4 {
        detail(format_args!(
            "GLENDA:IO_WRITEBACK id={id} offset={} bytes={}",
            p.offset, p.length
        ));
    } else if p.length != 0 {
        detail(format_args!(
            "GLENDA:IO_COMMIT_WRITE id={id} phase={} offset={}",
            p.phase, p.offset
        ));
    } else if p.phase != 0 {
        detail(format_args!("GLENDA:IO_JOURNAL id={id} phase={}", p.phase));
    }
    host.sync_stats.lock().active = false;
    detail(format_args!(
        "GLENDA:IO_PENDING id={id} slot={} tid={} generation={}",
        p.slot, p.tid, p.generation
    ));
    Ok(id)
}

pub(super) fn freeze() {
    BROKEN.store(1, Release);
}

pub(super) fn volume(host: &Host, op: u64) -> Reply {
    if !runtime::asynchronous() {
        return Ok(0);
    }
    if let Some(p) = PENDING.lock().as_ref() {
        if p.status.is_none() && p.phase != 0 {
            detail(format_args!(
                "GLENDA:IO_GATE id={} phase={} op={op}",
                p.id, p.phase
            ));
        }
    }
    drain(host)
}

pub(super) fn drain(host: &Host) -> Reply {
    if !runtime::asynchronous() {
        return Ok(0);
    }
    if BROKEN.load(Acquire) != 0 {
        return Err(-5);
    }
    // A dependent caller may complete the work, but only its original
    // requester can consume the terminal status.
    let Some(mut p) = PENDING.lock().take() else {
        return Ok(0);
    };
    let result = advance(host, &mut p, false);
    let slot = p.slot as usize;
    if p.status.is_none_or(|s| s > 0) || !(1..SLOTS).contains(&slot) {
        fail("nonterminal dependent flush")
    }
    detail(format_args!(
        "GLENDA:IO_STORED id={} slot={} tid={} generation={}",
        p.id, p.slot, p.tid, p.generation
    ));
    if COMPLETED.lock()[slot].replace(p).is_some() {
        fail("overwritten flush receipt")
    }
    result
}

fn advance(host: &Host, p: &mut Pending, detach: bool) -> Reply {
    if let Some(status) = p.status {
        return if status == 0 { Ok(0) } else { Err(status) };
    }
    let cpu = runtime::current().unwrap_or_else(|| fail("flush outside service lease"));
    if p.generation != host.generation.load(Relaxed)
        || DEVICE_GENERATION.load(Acquire) != p.generation
    {
        fail("flush binding changed")
    }
    let mut status = parallel::io::join(cpu, p.id);
    release(host);
    let now = machine::ticks();
    {
        let mut stats = host.sync_stats.lock();
        let channel = if p.length == 0 { 2 } else { 1 };
        stats.barriers += u64::from(status == 0 && channel == 2);
        stats.driver[channel] = stats.driver[channel].saturating_add(now.wrapping_sub(p.issue));
    }
    if p.phase != 0 {
        // POLICY is serialized, but the next barrier may publish a new
        // reservation. Never hold PENDING or the stats lock across storage.
        if status < 0 {
            let (op, bytes) = if p.length == 0 { (6, 0) } else { (5, p.length) };
            log(format_args!(
                "GLENDA:BLOCK_ERROR op={op} offset={} bytes={bytes} status={status}",
                p.offset
            ));
        }
        host.sync_stats.lock().active = true;
        if detach {
            REQUESTER.store(p.tid, Relaxed);
        }
        let mut mode = u64::from(detach);
        if runtime::track_writes() {
            let mut proof = PROOF.lock();
            if !detach || status != 0 || (p.phase == 5 && p.length == 0) {
                *proof = None;
            } else if runtime::writeback()
                && ((p.phase == 3 && p.length == 0) || (p.phase == 4 && p.length != 0))
            {
                if p.phase == 3 && !proof.as_mut().is_some_and(commit::Proof::arm_homes) {
                    fail("unpublished checkpoint");
                }
                mode = 3;
            } else if p.length == 0 && runtime::may_write(p.phase + 1) {
                if !proof.as_mut().is_some_and(|p2| p2.arm(p.phase + 1)) {
                    fail("unpublished commit slot");
                }
                mode = 2;
            }
        }
        status = host.call(5, 4, [RESUME, p.id, status as u64, mode]);
        REQUESTER.store(0, Relaxed);
        host.sync_stats.lock().active = false;
        if status > 0 {
            if !detach {
                fail("detached dependent drain")
            }
            p.status = Some(status);
            return publish(host, p.begin, status as u64);
        }
    }
    if status != 0 {
        freeze();
    }
    p.status = Some(status);
    let mut stats = host.sync_stats.lock();
    stats.count += 1;
    stats.ticks = stats
        .ticks
        .saturating_add(machine::ticks().wrapping_sub(p.begin));
    if show_details() || status != 0 {
        log(format_args!("GLENDA:FLUSH status={status}"))
    }
    if status == 0 { Ok(0) } else { Err(status) }
}

fn collect(host: &Host, slot: usize, cancel: bool) -> Reply {
    let saved = COMPLETED.lock()[slot].take();
    let mut p = match saved {
        Some(record) => record,
        None => PENDING.lock().take().ok_or(-116)?,
    };
    if p.slot != slot as u64 || p.generation != host.generation.load(Relaxed) {
        fail("changed flush recipient")
    }
    let r = advance(host, &mut p, !cancel);
    detail(format_args!(
        "GLENDA:IO_RESUME id={} slot={} tid={} turns={} leases={} peers={} overlap={} cancel={} status={}",
        p.id,
        p.slot,
        p.tid,
        p.turns,
        LEASE.load(Relaxed).wrapping_sub(p.lease),
        p.peers,
        p.overlap,
        u8::from(cancel),
        p.status.unwrap_or(-5)
    ));
    r
}

// POLICY is held across selection and grant publication. A parked result
// still owns the trap frame until the persona accepts the terminal status.
pub(super) fn reserved(slot: usize) -> bool {
    COMPLETED.lock()[slot].is_some()
        || PENDING
            .lock()
            .as_ref()
            .is_some_and(|p| p.slot == slot as u64)
}

pub(super) fn cancel(host: &Host, slot: u64) -> Reply {
    if runtime::asynchronous() && (1..SLOTS as u64).contains(&slot) && reserved(slot as usize) {
        retire(host, slot as usize);
    }
    Ok(0)
}

// A disappearing issuer has no syscall result destination. Always retire
// its slot after joining, while preserving the device failure for shutdown.
fn retire(host: &Host, slot: usize) {
    if let Err(e) = collect(host, slot, true) {
        freeze();
        log(format_args!("GLENDA:IO_CANCEL_ERROR status={e}"));
    }
}

pub(super) fn turn(host: &Host, result: i64) {
    if !runtime::asynchronous() {
        return;
    }
    let active = PENDING.lock().as_mut().map(|p| {
        p.turns += 1;
        p.slot as usize
    });
    if result == 1 {
        if let Some(slot) = active {
            retire(host, slot);
        }
        for slot in 1..SLOTS {
            if COMPLETED.lock()[slot].is_some() {
                retire(host, slot);
            }
        }
    }
}

pub(super) fn empty() -> bool {
    PENDING.lock().is_none()
        && COMPLETED.lock().iter().all(Option::is_none)
        && DEVICE_GENERATION.load(Acquire) == 0
}

pub(super) fn lease() {
    if runtime::asynchronous() {
        LEASE.fetch_add(1, Relaxed);
    }
}
pub(super) fn enter(host: &Host) {
    if !runtime::asynchronous() {
        return;
    }
    if let Some(p) = PENDING.lock().as_mut() {
        if host.slot.load(Relaxed) != p.slot && p.status.is_none() {
            p.peers += 1;
            p.overlap += u64::from(parallel::io::executing());
        }
    }
}
