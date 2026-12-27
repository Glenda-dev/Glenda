//! Measurements stay local until a diagnostic read. Overlap witnesses
//! contain actual individual user intervals, not queue or lease lifetimes.
use super::*;

macro_rules! counters {
    ($($field:ident),* $(,)?) => {
        pub(super) struct Stats { $(pub(super) $field: AtomicU64,)* }
        impl Stats { pub(super) const fn new() -> Self {
            Self { $($field: AtomicU64::new(0),)* }
        }}
    };
}
counters!(
    high,
    deferred,
    entries,
    calls,
    services,
    dispatch,
    timers,
    waits,
    user,
    system,
    longest_turn,
    longest_local,
    empty,
    possible,
    idle,
    wait,
    copied,
    turns,
    drained,
    remote,
    dwell,
    max_batch,
    peak_returns,
    admitted,
    posted,
    received,
    discarded,
    polls,
    poll_hits,
    poll_time,
    values,
    direct,
    notified,
    rechecked,
    parks,
    sent,
    merged
);

#[derive(Clone, Copy)]
pub(super) struct Span {
    pub(super) start: u64,
    pub(super) end: u64,
    tid: u64,
    slot: usize,
    decision: u64,
    root: u64,
}
impl Span {
    pub(super) const EMPTY: Self = Self {
        start: 0,
        end: 0,
        tid: 0,
        slot: 0,
        decision: 0,
        root: 0,
    };
    pub(super) fn new(g: Permit, start: u64, end: u64) -> Self {
        Self {
            start,
            end,
            tid: g.tid,
            slot: g.slot,
            decision: g.decision,
            root: g.root,
        }
    }
}

pub(super) struct Witness {
    last: [Span; MAX_CPUS],
    best: [Span; MAX_CPUS],
    width: usize,
}
impl Witness {
    pub(super) const fn new() -> Self {
        Self {
            last: [Span::EMPTY; MAX_CPUS],
            best: [Span::EMPTY; MAX_CPUS],
            width: 0,
        }
    }

    pub(super) fn record(&mut self, cpu: usize, d: &Domain, span: Span) {
        if !show_details() || self.width == d.count || span.end <= span.start {
            return;
        }
        self.last[cpu] = span;
        // The common interval ends at the earliest participating exit.
        // Only record samples from different CPUs that overlap that tick.
        for &i in d.cpus() {
            let end = self.last[i].end;
            if end <= span.start || end > span.end {
                continue;
            }
            let valid = |s: Span| s.start < end && s.end >= end;
            let width = d.cpus().iter().filter(|&&j| valid(self.last[j])).count();
            if width > self.width {
                self.width = width;
                for &j in d.cpus() {
                    let sample = self.last[j];
                    self.best[j] = if valid(sample) { sample } else { Span::EMPTY };
                }
            }
        }
    }

    fn report(&self, d: &Domain) {
        for &i in d.cpus() {
            let s = self.best[i];
            if s.slot != 0 {
                detail(format_args!(
                    "GLENDA:CPU_SPAN cpu={i} slot={} tid={} decision={} root={:#x} start={} end={}",
                    s.slot, s.tid, s.decision, s.root, s.start, s.end
                ));
            }
        }
        detail(format_args!("GLENDA:CPU_OVERLAP width={}", self.width));
    }
}

pub(in crate::resident) fn cpu_count() -> u64 {
    DOMAIN.get().map_or(1, |d| d.cpus().iter().filter(|&&i| cycle::enabled(i)).count() as u64)
}

pub(in crate::resident) fn cpu_info(host: &Host, index: u64) -> Reply {
    let ids = DOMAIN.get().map_or(&[0usize][..], Domain::cpus);
    let id = *ids.iter().filter(|&&i|cycle::enabled(i)).nth(index as usize).ok_or(-22_i64)?;
    let stats = &LANES[id].stats;
    let hundredths = |value| host.scale.nanos(value) / 10_000_000;
    let (user, system, idle, dispatch) = if published() {
        (
            stats.user.load(Relaxed),
            stats.system.load(Relaxed),
            stats.idle.load(Relaxed),
            stats.dispatch.load(Relaxed),
        )
    } else {
        let user = host.user_ticks.load(Relaxed);
        let idle = host.idle_ticks.load(Relaxed);
        (
            user,
            crate::platform::elapsed_ticks().saturating_sub(user + idle),
            idle,
            host.switches.load(Relaxed),
        )
    };
    let fields = [
        hundredths(user),
        hundredths(system),
        hundredths(idle),
        dispatch,
        cpu_count(),
        *ids.last().ok_or(-22_i64)? as u64 + 1,
    ];
    let caller = host.owner.load(Relaxed);
    if caller != ENV && caller != 24 {
        return Err(-13);
    }
    // SAFETY: The authenticated caller suspended at the synchronous
    // gateway. Only its reply words are borrowed for this copy.
    unsafe {
        ptr::copy_nonoverlapping(
            fields.as_ptr(),
            (control(caller) as *mut u64).add(8),
            fields.len(),
        )
    };
    Ok(id as u64)
}

pub(super) fn report(host: &Host, d: &Domain) {
    let mut copied = 0;
    let mut waits = 0;
    for &cpu in d.cpus() {
        let s = &LANES[cpu].stats;
        copied += s.copied.load(Relaxed);
        waits += s.waits.load(Relaxed);
        #[cfg(debug_assertions)]
        audit::report(cpu);
        detail(format_args!(
            "GLENDA:CPU_INTEREST cpu={cpu} enabled={} empty={} possible={}",
            u8::from(d.local && d.negative),
            s.empty.load(Relaxed),
            s.possible.load(Relaxed)
        ));
        detail(format_args!(
            "GLENDA:CPU_BOUND cpu={cpu} checked={} turn_ns={} local_ns={}",
            u8::from(cfg!(debug_assertions)),
            host.scale.nanos(s.longest_turn.load(Relaxed)),
            host.scale.nanos(s.longest_local.load(Relaxed)),
        ));
        detail(format_args!(
            "GLENDA:CPU_QUEUE cpu={cpu} high={} deferred={}",
            s.high.load(Relaxed),
            s.deferred.load(Relaxed)
        ));
        detail(format_args!(
            "GLENDA:CPU_COMPLETIONS cpu={cpu} turns={} drained={} remote={} batch={} high={} dwell_ns={} limit={}",
            s.turns.load(Relaxed),
            s.drained.load(Relaxed),
            s.remote.load(Relaxed),
            s.max_batch.load(Relaxed),
            s.peak_returns.load(Relaxed),
            host.scale.nanos(s.dwell.load(Relaxed)),
            d.batch
        ));
        detail(format_args!(
            "GLENDA:CPU_DRAIN cpu={cpu} issued={} posted={} received={} discarded={}",
            s.admitted.load(Relaxed),
            s.posted.load(Relaxed),
            s.received.load(Relaxed),
            s.discarded.load(Relaxed)
        ));
        let (idle_ipi, user_ipi) = smp::kick_counts(cpu);
        detail(format_args!(
            "GLENDA:CPU_NOTIFY cpu={cpu} tickless={} merge={} parks={} sent={} merged={}",
            u8::from(d.tickless),
            u8::from(d.merge),
            s.parks.load(Relaxed),
            s.sent.load(Relaxed),
            s.merged.load(Relaxed)
        ));
        detail(format_args!(
            "GLENDA:CPU_WAKE cpu={cpu} mode={} direct={} notified={} changed={}",
            d.wake,
            s.direct.load(Relaxed),
            s.notified.load(Relaxed),
            s.rechecked.load(Relaxed)
        ));
        detail(format_args!(
            "GLENDA:CPU_POLL cpu={cpu} polls={} hits={} spin_ns={} values={}",
            s.polls.load(Relaxed),
            s.poll_hits.load(Relaxed),
            host.scale.nanos(s.poll_time.load(Relaxed)),
            s.values.load(Relaxed)
        ));
        detail(format_args!(
            "GLENDA:CPU_WORK cpu={cpu} entries={} calls={} services={} dispatch={} timers={}",
            s.entries.load(Relaxed),
            s.calls.load(Relaxed),
            s.services.load(Relaxed),
            s.dispatch.load(Relaxed),
            s.timers.load(Relaxed)
        ));
        detail(format_args!(
            "GLENDA:CPU_TIME cpu={cpu} user_ns={} system_ns={} idle_ns={} policy_wait_ns={} idle_ipi={idle_ipi} user_ipi={user_ipi}",
            host.scale.nanos(s.user.load(Relaxed)),
            host.scale.nanos(s.system.load(Relaxed)),
            host.scale.nanos(s.idle.load(Relaxed)),
            host.scale.nanos(s.wait.load(Relaxed))
        ));
    }
    POLICY.lock().witness.report(d);
    detail(format_args!("GLENDA:USER_COW faults={copied}"));
    detail(format_args!("GLENDA:IDLE waits={waits}"));
    detail(format_args!("GLENDA:CPU_RETIRED count={}", d.count));
}
