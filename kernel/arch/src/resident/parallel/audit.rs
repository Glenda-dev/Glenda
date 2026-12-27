//! Additional debug-assertion checks on the resident scheduler. Track only
//! locks and loans actually used at the grant/receipt boundary. The full
//! service graph has its own ownership rules beyond this module.
use super::*;

const FREE: usize = 0;
const POLICY_TURN: usize = 1;
const CONTEXT: usize = 2;
const READER: usize = 3;
const LOOKUP: usize = 4;
const SLEEP: usize = 5;

#[repr(align(128))]
struct Track {
    phase: AtomicUsize,
    service: AtomicU64,
    permit: AtomicU64,
    lookup: AtomicU64,
}

static TRACK: [Track; MAX_CPUS] = [const {
    Track {
        phase: AtomicUsize::new(FREE),
        service: AtomicU64::new(0),
        permit: AtomicU64::new(0),
        lookup: AtomicU64::new(0),
    }
}; MAX_CPUS];

#[must_use]
pub(super) struct Scope(usize, usize, usize);

impl Drop for Scope {
    fn drop(&mut self) {
        let Scope(cpu, old, current) = *self;
        if TRACK[cpu]
            .phase
            .compare_exchange(current, old, Relaxed, Relaxed)
            .is_err()
        {
            fail("SMP loan release order");
        }
    }
}

fn enter(cpu: usize, from: usize, to: usize) -> Check<Scope> {
    if cpu >= MAX_CPUS
        || TRACK[cpu]
            .phase
            .compare_exchange(from, to, Relaxed, Relaxed)
            .is_err()
    {
        return Err("SMP loan acquisition order");
    }
    Ok(Scope(cpu, from, to))
}

fn inactive(cpu: usize) -> Check {
    let lane = &LANES[cpu];
    if lane.executing.load(Relaxed) | lane.reading.load(Relaxed) != 0 {
        return Err("SMP active reader across policy or sleep");
    }
    Ok(())
}

pub(super) fn service(cpu: usize) -> Check<Scope> {
    inactive(cpu)?;
    if !POLICY.is_locked() {
        return Err("policy without instance");
    }
    TRACK[cpu].service.fetch_add(1, Relaxed);
    enter(cpu, FREE, POLICY_TURN)
}

pub(super) fn context(cpu: usize) -> Check<Scope> {
    enter(cpu, POLICY_TURN, CONTEXT)
}

pub(super) fn reader(cpu: usize, job: &Run, d: &Domain) -> Check<Scope> {
    inactive(cpu)?;
    if job.grant.cpu != cpu
        || job.grant.decision & 255 != cpu as u64
        || job.budget == 0
        || job.budget > d.hz / 100
    {
        return Err("SMP CPU identity or credit");
    }
    TRACK[cpu].permit.fetch_add(1, Relaxed);
    enter(cpu, FREE, READER)
}

pub(super) fn lookup(g: Permit) -> Check<Scope> {
    let lane = &LANES[g.cpu];
    if lane.reading.load(Relaxed) != g.root || lane.executing.load(Relaxed) != g.decision {
        return Err("local copy outside pinned reader");
    }
    TRACK[g.cpu].lookup.fetch_add(1, Relaxed);
    enter(g.cpu, READER, LOOKUP)
}

pub(super) fn park(cpu: usize) -> Check<Scope> {
    inactive(cpu)?;
    enter(cpu, FREE, SLEEP)
}

pub(super) fn report(cpu: usize) {
    let t = &TRACK[cpu];
    if t.phase.load(Relaxed) != FREE {
        fail("resident loan survived retirement")
    }
    detail(format_args!(
        "GLENDA:CPU_AUDIT cpu={cpu} service={} permits={} lookups={} active=0",
        t.service.load(Relaxed),
        t.permit.load(Relaxed),
        t.lookup.load(Relaxed)
    ));
}
