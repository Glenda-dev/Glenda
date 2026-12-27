//! Measurements stay local until a diagnostic read. Overlap witnesses
//! contain actual individual user intervals, not queue or lease lifetimes.
use super::*;

// Writes made on behalf of a different CPU do not share a cache
// line with the local worker's instruction and idle counters.
#[repr(C, align(128))]
pub(super) struct Delivery {
    pub(super) high: AtomicU64,
    pub(super) admitted: AtomicU64,
    pub(super) received: AtomicU64,
    pub(super) discarded: AtomicU64,
    pub(super) dwell: AtomicU64,
    pub(super) sent: AtomicU64,
    pub(super) merged: AtomicU64,
}

macro_rules! counters {
    ($($field:ident),* $(,)?) => {
        #[repr(C, align(128))]
        pub(super) struct Stats {
            pub(super) delivery: Delivery,
            pub(super) asleep: idle::Idle,
            $(pub(super) $field: AtomicU64,)*
        }
        impl Stats { pub(super) const fn new() -> Self {
            Self {
                delivery: Delivery {
                    high: AtomicU64::new(0),
                    admitted: AtomicU64::new(0),
                    received: AtomicU64::new(0),
                    discarded: AtomicU64::new(0),
                    dwell: AtomicU64::new(0),
                    sent: AtomicU64::new(0),
                    merged: AtomicU64::new(0),
                },
                asleep: idle::Idle::new(),
                $($field: AtomicU64::new(0),)*
            }
        }}
    };
}
counters!(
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
    max_batch,
    peak_returns,
    posted,
    polls,
    poll_hits,
    poll_time,
    values,
    wall_calls,
    direct,
    notified,
    rechecked,
    parks,
    switches,
    charged,
    preferred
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

fn sample(host: &Host, cpu: usize) -> [u64; 5] {
    // USER_HZ is 100 regardless of the platform clock. HALT/WFI
    // includes time awaiting policy. CPU_TIME still reports the two
    // disjoint sleep reasons separately.
    let hundredths = |ticks| host.scale.nanos(ticks) / 10_000_000;
    if !published() {
        return [0, hundredths(crate::platform::elapsed_ticks()), 0, 0, 0];
    }
    let stats = &LANES[cpu].stats;
    [
        hundredths(stats.user.load(Relaxed)),
        hundredths(stats.system.load(Relaxed)),
        hundredths(stats.asleep.ticks(machine::ticks)),
        stats.charged.load(Relaxed),
        stats.switches.load(Relaxed),
    ]
}

pub(in crate::resident) fn cpu_totals(host: &Host) -> [u64; 6] {
    let mut total = [0u64; 6];
    let ids = DOMAIN.get().map_or(&[0usize][..], Domain::cpus);
    for &id in ids {
        if cycle::enabled(id) {
            for (dest, item) in total.iter_mut().zip(sample(host, id)) {
                *dest = dest.saturating_add(item);
            }
        }
    }
    total[5] = host.boot_seconds;
    total
}

// Both private CPU queries use the six existing reply words. The bitmap
// is for the actual online set, independent of lease capacity and affinity.
// A cycle is a temporary hole, so it must not reduce the reported width.
pub(in crate::resident) fn cpu_mask(host: &Host) -> Reply {
    let mut fields = [1, 0, 0, 0, 1, 1];
    if let Some(d) = DOMAIN.get() {
        fields[..4].copy_from_slice(&d.online);
        fields[4] = d.count as u64;
        fields[5] = *d.cpus().last().ok_or(-22_i64)? as u64 + 1;
        if let Some(cpu) = cycle::withdrawn() {
            fields[cpu / 64] &= !(1 << (cpu % 64));
            fields[4] -= 1;
        }
    }
    reply_info(host, 0, &fields)
}

pub(in crate::resident) fn cpu_info(host: &Host, index: u64) -> Reply {
    let ids = DOMAIN.get().map_or(&[0usize][..], Domain::cpus);
    let removed = cycle::withdrawn();
    let i = index as usize;
    let skip = removed.is_some_and(|v| ids.get(i).is_some_and(|&id| v <= id));
    let id = *ids.get(i + usize::from(skip)).ok_or(-22_i64)?;
    let [user, system, idle, _, switches] = sample(host, id);
    let fields = [
        user,
        system,
        idle,
        switches,
        (ids.len() - usize::from(removed.is_some())) as u64,
        *ids.last().ok_or(-22_i64)? as u64 + 1,
    ];
    reply_info(host, id as u64, &fields)
}

fn reply_info(host: &Host, value: u64, fields: &[u64; 6]) -> Reply {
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
    Ok(value)
}

pub(super) fn report(host: &Host, d: &Domain) {
    let mut copied = 0;
    let mut waits = 0;
    for &cpu in d.cpus() {
        let s = &LANES[cpu].stats;
        detail(format_args!(
            "GLENDA:CPU_ORDER cpu={cpu} work={} preferred={}",
            u8::from(d.work_first),
            s.preferred.load(Relaxed)
        ));
        let parked = s.asleep.ticks(machine::ticks);
        if parked != s.idle.load(Relaxed).wrapping_add(s.wait.load(Relaxed))
            || s.switches.load(Relaxed) > s.dispatch.load(Relaxed)
        {
            fail("inconsistent CPU accounting");
        }
        detail(format_args!(
            "GLENDA:CPU_ACCOUNT cpu={cpu} switches={} sleep_ticks={parked} idle_ticks={} wait_ticks={}",
            s.switches.load(Relaxed),
            s.idle.load(Relaxed),
            s.wait.load(Relaxed)
        ));
        copied += s.copied.load(Relaxed);
        waits += s.waits.load(Relaxed);
        #[cfg(debug_assertions)]
        audit::report(cpu);
        detail(format_args!(
            "GLENDA:CPU_WALL cpu={cpu} enabled={} calls={}",
            u8::from(d.local && d.wall),
            s.wall_calls.load(Relaxed)
        ));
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
            s.delivery.high.load(Relaxed),
            s.deferred.load(Relaxed)
        ));
        detail(format_args!(
            "GLENDA:CPU_COMPLETIONS cpu={cpu} turns={} drained={} remote={} batch={} high={} dwell_ns={} limit={}",
            s.turns.load(Relaxed),
            s.drained.load(Relaxed),
            s.remote.load(Relaxed),
            s.max_batch.load(Relaxed),
            s.peak_returns.load(Relaxed),
            host.scale.nanos(s.delivery.dwell.load(Relaxed)),
            d.batch
        ));
        detail(format_args!(
            "GLENDA:CPU_DRAIN cpu={cpu} issued={} posted={} received={} discarded={}",
            s.delivery.admitted.load(Relaxed),
            s.posted.load(Relaxed),
            s.delivery.received.load(Relaxed),
            s.delivery.discarded.load(Relaxed)
        ));
        let (idle_ipi, user_ipi) = smp::kick_counts(cpu);
        detail(format_args!(
            "GLENDA:CPU_NOTIFY cpu={cpu} tickless={} merge={} parks={} sent={} merged={}",
            u8::from(d.tickless),
            u8::from(d.merge),
            s.parks.load(Relaxed),
            s.delivery.sent.load(Relaxed),
            s.delivery.merged.load(Relaxed)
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
    {
        let policy = POLICY.lock();
        policy.witness.report(d);
        detail(format_args!(
            "GLENDA:CPU_REFILL limit={} attempts={} accepted={} peak={}",
            d.selections, policy.refills, policy.accepted, policy.peak
        ));
    }
    detail(format_args!("GLENDA:USER_COW faults={copied}"));
    detail(format_args!("GLENDA:IDLE waits={waits}"));
    detail(format_args!("GLENDA:CPU_RETIRED count={}", d.count));
}
