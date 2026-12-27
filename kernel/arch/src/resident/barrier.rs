//! A clean mounted flush owns no volume data pages. Only this case can
//! unwind the storage and Persona stacks before collecting its receipt.
//! All pending metadata is accessed by POLICY. The independent worker
//! receives just the device generation and a non-reentrant BLK stack.
use super::*;
use core::sync::atomic::Ordering::{AcqRel, Acquire, Release};
use crate::resident::block_irq as runtime;

pub(super) const CLEAN: u64 = 0x31464c47;
static DEVICE_GENERATION: AtomicU64 = AtomicU64::new(0);
static BROKEN: AtomicU64 = AtomicU64::new(0);
static LEASE: AtomicU64 = AtomicU64::new(0);
static REQUESTER: AtomicU64 = AtomicU64::new(0);
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
struct Pending {
    id: u64,
    slot: u64,
    tid: u64,
    generation: u64,
    begin: u64,
    issue: u64,
    turns: u64,
    lease: u64,
    peers: u64,
    overlap: u64,
    status: Option<i64>,
}

pub(super) fn control(host: &Host, op: u64, tid: u64, id: u64, reserved: u64) -> Reply {
    if reserved != 0 || tid == 0 || host.owner.load(Relaxed) != ENV {
        return Err(-22);
    }
    let slot = host.slot.load(Relaxed) as usize;
    if runtime::current().is_none()
        || !(1..SLOTS).contains(&slot)
        || CONTEXTS.lock()[slot].identity[0] != tid
    {
        return Err(-116);
    }
    match op {
        1 if id == 0 => {
            if PENDING.lock().is_some() {
                return host.checkpoint(false);
            }
            REQUESTER.store(tid, Relaxed);
            let r = host.checkpoint_mode(false, CLEAN);
            REQUESTER.store(0, Relaxed);
            r
        }
        2 if id != 0 => {
            let slot = host.slot.load(Relaxed);
            if !PENDING.lock().as_ref().is_some_and(|p| {
                p.id == id
                    && p.slot == slot
                    && p.tid == tid
                    && p.generation == host.generation.load(Relaxed)
            }) {
                return Err(-116);
            }
            finish(host, false)
        }
        _ => Err(-22),
    }
}

pub(super) fn begin(host: &Host, issue: u64) -> i64 {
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
    DEVICE_GENERATION.store(generation, Release);
    runtime::snapshot();
    let id = parallel::io::flush(cpu);
    if id <= 0 {
        if id < 0 {
            BROKEN.store(1, Release);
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
    if op != 6
        || off != 0
        || tag & 65535 != 0
        || host.active.load(Acquire) & (1 << BLK) == 0
        || host.generation.load(Relaxed) != generation
    {
        return Some(-13);
    }
    // SAFETY: begin reserved the BLK stack and private control word before
    // publishing the job. This leaf never reads or writes the ENV owner,
    // task registers, storage stack, user loan, dirty map or volume data.
    let call = crate::hardware::block(QUEUE, DEVICE, 1, generation);
    Some(unsafe {
        (DEVICE as *mut u64).add(2).write(tag);
        glenda_leaf_call(
            host.entries[BLK as usize],
            control_bank(),
            6,
            call.as_ptr() as u64,
        )
    } as i64)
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
    host.sync_stats.lock().active = false;
    detail(format_args!(
        "GLENDA:IO_PENDING id={id} slot={} tid={} generation={}",
        p.slot, p.tid, p.generation
    ));
    Ok(id)
}

pub(super) fn drain(host: &Host) -> Reply {
    if !runtime::asynchronous() {
        return Ok(0);
    }
    if BROKEN.load(Acquire) != 0 {
        return Err(-5);
    }
    let mut guard = PENDING.lock();
    let Some(p) = guard.as_mut() else {
        return Ok(0);
    };
    if p.status.is_none() {
        let cpu = runtime::current().unwrap_or_else(|| fail("flush outside service lease"));
        if p.generation != host.generation.load(Relaxed)
            || DEVICE_GENERATION.load(Acquire) != p.generation
        {
            fail("flush binding changed");
        }
        let status = parallel::io::join(cpu, p.id);
        release(host);
        p.status = Some(status);
        if status != 0 {
            BROKEN.store(1, Release);
        }
        let now = machine::ticks();
        let mut stats = host.sync_stats.lock();
        stats.count += 1;
        stats.barriers += u64::from(status == 0);
        stats.driver[2] = stats.driver[2].saturating_add(now.wrapping_sub(p.issue));
        stats.ticks = stats.ticks.saturating_add(now.wrapping_sub(p.begin));
        if show_details() || status != 0 {
            log(format_args!("GLENDA:FLUSH status={status}"))
        }
    }
    match p.status {
        Some(0) => Ok(0),
        Some(e) if e < 0 => Err(e),
        _ => Err(-5),
    }
}

fn finish(host: &Host, cancel: bool) -> Reply {
    let r = drain(host);
    let p = PENDING.lock().take().ok_or(-116)?;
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

pub(super) fn cancel(host: &Host, slot: u64) -> Reply {
    if runtime::asynchronous() && PENDING.lock().as_ref().is_some_and(|p| p.slot == slot) {
        return finish(host, true);
    }
    Ok(0)
}

pub(super) fn turn(host: &Host, result: i64) {
    if !runtime::asynchronous() {
        return;
    }
    if let Some(p) = PENDING.lock().as_mut() {
        p.turns += 1;
    } else {
        return;
    }
    if result == 1 {
        finish(host, true).unwrap_or_else(|_| fail("undrained final barrier"));
    }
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
