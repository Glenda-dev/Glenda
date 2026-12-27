//! A single storage lease is lent only under POLICY. Worker selection is
//! revocable for synchronous loans before the claimant owns the operation.
//! Publishing a detached transfer commits it to exactly one worker. No
//! worker touches the sender's ENV stack or mutable receipt.
use super::*;
use crate::resident::block_irq as runtime;

const OFFER: u64 = 1;
const OWNED: u64 = 2;
const RETURNING: u64 = 3;
const DONE: u64 = 4;

// High 48 bits: nonrepeating reservation, then logical CPU and phase.
static PHASE: AtomicU64 = AtomicU64::new(0);
static ISSUED: AtomicU64 = AtomicU64::new(0);
static LOCAL: AtomicU64 = AtomicU64::new(0);
static CANCEL: AtomicU64 = AtomicU64::new(0);
static COMPLETED: AtomicU64 = AtomicU64::new(0);
static FROM: AtomicUsize = AtomicUsize::new(0);
static ARGS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static ASYNC: AtomicBool = AtomicBool::new(false);
static WAITER: AtomicUsize = AtomicUsize::new(MAX_CPUS);
static RESULT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn empty() -> bool {
    PHASE.load(Acquire) == 0
}
pub(super) fn retired() -> Check {
    let issued = ISSUED.load(Acquire);
    let cancelled = CANCEL.load(Acquire);
    let completed = COMPLETED.load(Acquire);
    let local = LOCAL.load(Acquire);
    if !empty() || !barrier::empty() || cancelled + completed != issued {
        return Err("unretired IO reservation");
    }
    if issued + local != 0 {
        detail(format_args!(
            "GLENDA:IO_DRAIN reservations={issued} withdrawn={cancelled} completed={completed} local={local} live=0"
        ));
    }
    Ok(())
}

fn candidate(cpu: usize, d: &Domain, detach: bool) -> Option<usize> {
    if d.count < 2 || !cycle::enabled(cpu) {
        return None;
    }
    let local = runtime::receives(cpu);
    let issued = ISSUED.load(Relaxed) as usize;
    // Rotate a forwarding-only CPU among reachable peers. Otherwise
    // every gap in the target mask would bias the peer after that gap.
    let start = if local {
        issued % d.count
    } else {
        let destinations = d
            .cpus()
            .iter()
            .enumerate()
            .filter(|(_, i)| cycle::enabled(**i) && runtime::receives(**i));
        let count = destinations.clone().count();
        destinations.into_iter().nth(issued.checked_rem(count)?)?.0
    };
    let mut spare = None;
    let mut reachable = None;
    for n in 0..d.count {
        let i = d.ids[(start + n) % d.count];
        if i == cpu || !cycle::enabled(i) || !runtime::receives(i) {
            continue;
        }
        // A running peer revisits io::serve before the next POLICY
        // try_lock. Even a full CPU inbox cannot block this separate loan.
        if !local && reachable.is_none() {
            reachable = Some(i);
        }
        if LANES[i].ready.load(Acquire) != 0 {
            continue;
        }
        if LANES[i].sleeping.load(SeqCst) {
            return Some(i);
        }
        // Workers between their last completion and the next park also
        // revisit the mailbox. No timer or execution permit is in flight.
        if detach && spare.is_none() && LANES[i].occupied.load(Acquire) == 0 {
            spare = Some(i);
        }
    }
    spare.or(reachable)
}

pub(crate) fn submit(cpu: usize, args: [u64; 3]) -> i64 {
    issue(cpu, args, false)
}
pub(crate) fn flush(cpu: usize) -> i64 {
    issue(cpu, [6, 0, 0], true)
}

pub(crate) fn write(cpu: usize, offset: u64, length: u64) -> i64 {
    issue(cpu, [5, offset, length], true)
}

// A detached return is either a reservation id or a terminal status.
// Never interpret a local byte count as a reservation.
fn execute(cpu: usize, args: [u64; 3], detach: bool) -> i64 {
    let status = runtime::execute(cpu, args);
    if !detach || status < 0 {
        return status;
    }
    if status as u64 == args[2] { 0 } else { -5 }
}

fn issue(cpu: usize, args: [u64; 3], detach: bool) -> i64 {
    let d = domain();
    if !d.cpus().contains(&cpu) || !POLICY.is_locked() || CLOSING.load(Acquire) || !empty() {
        return -16;
    }
    let local = runtime::receives(cpu);
    let Some(target) = candidate(cpu, d, detach) else {
        if !local {
            return -19;
        }
        LOCAL.fetch_add(1, Relaxed);
        return execute(cpu, args, detach);
    };
    let id = ISSUED.fetch_add(1, Relaxed) + 1;
    if id > u64::MAX >> 16 {
        fail("IO reservation exhausted")
    }
    let token = (id << 16) | ((target as u64) << 8);
    FROM.store(cpu, Relaxed);
    ASYNC.store(detach, Relaxed);
    WAITER.store(MAX_CPUS, Relaxed);
    for (out, arg) in ARGS.iter().zip(args) {
        out.store(arg, Relaxed)
    }
    PHASE.store(token | OFFER, SeqCst);
    let lane = &LANES[target];
    if lane.sleeping.load(SeqCst) {
        lane.notify(target, d).unwrap_or_else(|e| fail(e));
    }
    if detach {
        // No sender stack, no admission timer and no withdrawn offer.
        // The reservation itself is joinable, even before the target runs.
        return id as i64;
    }
    let now = machine::ticks();
    let end = now.saturating_add(d.hz.saturating_mul(20));
    // A forwarding-only owner has no safe local retry. Keep the original
    // reservation until its terminal receipt or the existing fail-stop.
    let admit = if local {
        now.saturating_add(d.hz.div_ceil(1000))
    } else {
        end
    };
    loop {
        // Sample the clock before checking for terminal publication.
        // A descheduled lender can resume after both DONE and its timer.
        let now = machine::ticks();
        let phase = PHASE.load(Acquire);
        if phase == token | DONE {
            let status = RESULT.load(Relaxed) as i64;
            PHASE.store(0, Release);
            COMPLETED.fetch_add(1, Release);
            return status;
        }
        if phase >> 8 != token >> 8 || now >= end {
            fail("lost storage receipt")
        }
        if local && phase == token | OFFER && now >= admit {
            if PHASE.compare_exchange(phase, 0, AcqRel, Acquire).is_ok() {
                // No target has read the controls. Only the local branch
                // below can now allocate a driver ticket for this loan.
                CANCEL.fetch_add(1, Relaxed);
                return runtime::execute(cpu, args);
            }
            continue;
        }
        if phase == token | RETURNING {
            // The sender may already have interrupted us. Join its single
            // IPI send before allowing the endpoint to be sealed.
            core::hint::spin_loop();
        } else {
            let until = if phase == token | OFFER { admit } else { end };
            smp::idle(cpu, until).unwrap_or_else(|e| fail(e));
        }
    }
}

pub(super) fn offered(cpu: usize) -> bool {
    PHASE.load(SeqCst) & 65535 == ((cpu as u64) << 8) | OFFER
}

pub(super) fn serve(cpu: usize, d: &Domain) -> Check<bool> {
    let offer = PHASE.load(Acquire);
    if offer & 65535 != ((cpu as u64) << 8) | OFFER || !cycle::enabled(cpu) {
        return Ok(false);
    }
    let token = offer & !255;
    if PHASE
        .compare_exchange(offer, token | OWNED, AcqRel, Acquire)
        .is_err()
    {
        return Ok(false);
    }
    let owner = FROM.load(Relaxed);
    let detach = ASYNC.load(Relaxed);
    if owner == cpu || !d.cpus().contains(&owner) || (!detach && !POLICY.is_locked()) {
        return Err("invalid storage lender");
    }
    // The worker may have been idle through earlier service-root edits.
    machine::activate(d.root, d.low);
    let args = core::array::from_fn(|i| ARGS[i].load(Relaxed));
    if detach
        && args != [6, 0, 0]
        && !matches!(args, [5, off, n] if (off | n) % 4096 == 0 && n > 0 && n <= 4 << 20 && off.checked_add(n).is_some())
    {
        return Err("unexpected detached transfer");
    }
    let result = execute(cpu, args, detach);
    RESULT.store(result as u64, Relaxed);
    PHASE.store(token | RETURNING, SeqCst);
    let to = if detach { WAITER.load(SeqCst) } else { owner };
    if to != MAX_CPUS {
        cycle::kick(to)?;
    }
    PHASE.store(token | DONE, Release);
    Ok(true)
}

// POLICY admits one waiter. SC publication and recheck pair with the
// worker's RETURNING marker. The receipt is consumed exactly once.
pub(crate) fn join(cpu: usize, id: u64) -> i64 {
    let d = domain();
    if !d.cpus().contains(&cpu) || !POLICY.is_locked() || !ASYNC.load(Acquire) || id == 0 {
        fail("invalid flush waiter")
    }
    WAITER.store(cpu, SeqCst);
    let end = machine::ticks().saturating_add(d.hz.saturating_mul(20));
    loop {
        // As in issue(), a completed receipt outranks a late timer sample.
        // RETURNING still owns its IPI and is never sufficient for reuse.
        let expired = machine::ticks() >= end;
        let phase = PHASE.load(SeqCst);
        if phase >> 16 != id || (expired && phase & 255 != DONE) {
            fail("lost flush receipt")
        }
        match phase & 255 {
            DONE => {
                let status = RESULT.load(Relaxed) as i64;
                PHASE.store(0, Release);
                COMPLETED.fetch_add(1, Release);
                return status;
            }
            OFFER | OWNED => {
                if (phase >> 8) & 255 == cpu as u64 {
                    fail("storage worker waiting on its own reservation")
                }
                smp::idle(cpu, end).unwrap_or_else(|e| fail(e));
            }
            RETURNING => core::hint::spin_loop(),
            _ => fail("unclaimed flush"),
        }
    }
}

pub(crate) fn executing() -> bool {
    PHASE.load(Acquire) & 255 == OWNED
}

pub(crate) fn ready(id: u64) -> bool {
    let phase = PHASE.load(Acquire);
    phase >> 16 == id && phase & 255 == DONE
}
