//! A single storage lease is lent only under POLICY. Worker selection is
//! revocable before the claimant owns the operation, never after ticket
//! issuance. No worker touches the sender's ENV stack or mutable receipt.
use super::*;
use machine::plic::owner::runtime;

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
static RESULT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn empty() -> bool {
    PHASE.load(Acquire) == 0
}
pub(super) fn retired() -> Check {
    let issued = ISSUED.load(Acquire);
    let cancelled = CANCEL.load(Acquire);
    let completed = COMPLETED.load(Acquire);
    let local = LOCAL.load(Acquire);
    if !empty() || cancelled + completed != issued {
        return Err("unretired IO reservation");
    }
    if issued + local != 0 {
        detail(format_args!(
            "GLENDA:IO_DRAIN reservations={issued} withdrawn={cancelled} completed={completed} local={local} live=0"
        ));
    }
    Ok(())
}

fn candidate(cpu: usize, d: &Domain) -> Option<usize> {
    if d.count < 2 || !cycle::enabled(cpu) {
        return None;
    }
    let start = ISSUED.load(Relaxed) as usize % d.count;
    (0..d.count)
        .map(|n| d.ids[(start + n) % d.count])
        .find(|&i| {
            i != cpu
                && cycle::enabled(i)
                && LANES[i].sleeping.load(SeqCst)
                && LANES[i].ready.load(Acquire) == 0
        })
}

pub(crate) fn submit(cpu: usize, args: [u64; 3]) -> i64 {
    let d = domain();
    if !d.cpus().contains(&cpu) || !POLICY.is_locked() || CLOSING.load(Acquire) || !empty() {
        return -16;
    }
    let Some(target) = candidate(cpu, d) else {
        LOCAL.fetch_add(1, Relaxed);
        return runtime::execute(cpu, args);
    };
    let id = ISSUED.fetch_add(1, Relaxed) + 1;
    if id > u64::MAX >> 16 {
        fail("IO reservation exhausted")
    }
    let token = (id << 16) | ((target as u64) << 8);
    FROM.store(cpu, Relaxed);
    for (out, arg) in ARGS.iter().zip(args) {
        out.store(arg, Relaxed)
    }
    let now = machine::ticks();
    let admit = now.saturating_add(d.hz.div_ceil(1000));
    let end = now.saturating_add(d.hz.saturating_mul(20));
    PHASE.store(token | OFFER, SeqCst);
    let lane = &LANES[target];
    if lane.sleeping.load(SeqCst) {
        lane.notify(target, d).unwrap_or_else(|e| fail(e));
    }
    loop {
        let phase = PHASE.load(Acquire);
        if phase == token | DONE {
            let status = RESULT.load(Relaxed) as i64;
            PHASE.store(0, Release);
            COMPLETED.fetch_add(1, Release);
            return status;
        }
        if phase >> 8 != token >> 8 || machine::ticks() >= end {
            fail("lost storage receipt")
        }
        if phase == token | OFFER && machine::ticks() >= admit {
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
            // SBI call before allowing the endpoint to be sealed.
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
    if owner == cpu || !d.cpus().contains(&owner) || !POLICY.is_locked() {
        return Err("invalid storage lender");
    }
    // The worker may have been idle through earlier service-root edits.
    machine::activate(d.root, d.low);
    let args = core::array::from_fn(|i| ARGS[i].load(Relaxed));
    let result = runtime::execute(cpu, args);
    RESULT.store(result as u64, Relaxed);
    PHASE.store(token | RETURNING, Release);
    cycle::kick(owner)?;
    PHASE.store(token | DONE, Release);
    Ok(true)
}
