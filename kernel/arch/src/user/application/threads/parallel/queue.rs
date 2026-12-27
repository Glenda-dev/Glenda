//! Run the per-thread sender in the caller's read-side critical section.
//! No shared service identity, user task borrow or service stack is used.
use super::*;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Policy {
    Gate,
    Local,
    Checked,
    AckOnly,
}
pub(super) fn policy() -> Policy {
    let mut configured = None;
    for arg in crate::platform::options().text.split_ascii_whitespace() {
        if let Some(v) = arg.strip_prefix("glenda.native.queue=") {
            if configured.is_some() {
                fail("duplicate Native queue policy")
            }
            configured = Some(match v {
                "local" => Policy::Local,
                "checked" => Policy::Checked,
                "ack-only" => Policy::AckOnly,
                "gate" => Policy::Gate,
                _ => fail("invalid Native queue policy"),
            });
        }
    }
    configured.unwrap_or(Policy::Gate)
}

pub(super) enum Outcome {
    Gate,
    Returned { resumable: bool },
    Service(Submitted, Option<(u64, u64)>),
}

pub(super) fn run(
    app: &Process,
    _reader: &native::Lease,
    slot: u64,
    job: &mut Job,
    seen: u64,
    lane: &mut super::Stats,
    settings: &Settings,
) -> Outcome {
    let req = decode(&job.frame);
    let clock = req.method == 0x407;
    if req.number != INVOKE {
        return Outcome::Gate;
    }
    let stats = &mut lane.queues;
    if clock {
        if !settings.local_clock {
            return Outcome::Gate;
        }
    } else {
        if settings.queue == Policy::Gate
            || !matches!(req.method, 0x510..=0x512 | 0x702 | 0x703)
            || settings.queue == Policy::AckOnly && req.method != 0x511
        {
            return Outcome::Gate;
        }
        stats.attempts += 1;
    }
    // An editor can hold task/thread/endpoint locks while draining this
    // reader. Never spin on such a lock, or nest locks in this section.
    // Release the lease before every serialized fallback.
    let i = slot as usize - 1;
    let mut proof = None;
    if !memory::fresh(seen)
        || !THREADS[i].try_lock().is_some_and(|t| {
            if t.state != STARTED || t.info[0] != job.tid || t.task != job.task || t.pending != 0 {
                return false;
            }
            if req.method == 0x511 && checked() && t.signal.is_none() {
                proof = ANSWERS.sample(i, job.tid);
            }
            true
        })
        || !process::can_invoke(job.task, job.root, job.frame.pc)
    {
        return Outcome::Gate;
    }
    let Some(mut guard) = CHANNELS[i].try_lock() else {
        return Outcome::Gate;
    };
    let Some(Endpoint { mapping, pair }) = guard.as_mut() else {
        return Outcome::Gate;
    };
    if mapping.root != job.root {
        return Outcome::Gate;
    }
    // From here until publication the caller owns this exact stopped
    // endpoint. An accepted prefix stays committed even if a later SQE fails.
    let start = machine::ticks();
    let before = pair.cursors().2;
    let reply = mapping.submit(app, pair, req, start);
    mapping.publish(pair, before);
    let end = machine::ticks();
    // ReadClock is a register reply, including on an Invoke error. It never
    // consumes SQEs or delivers signals. Once submitted it cannot fall back.
    if clock {
        lane.service
            .clock
            .returned(end.saturating_sub(start), reply.0 != 0);
        return returned(job, reply, true);
    }
    let cursors = pair.cursors();
    stats.local += 1;
    stats.ticks += end.saturating_sub(start);
    if reply.0 != 0 {
        stats.errors += 1;
    }
    if req.method == 0x510 {
        stats.accepted += reply.1;
    }
    if req.method == 0x511 && reply.0 == 0 {
        stats.acks += 1;
    }
    let (head, ack, tail, _) = cursors;
    let mut needs_signal = req.method == 0x511 && reply.0 == 0 && head == ack && ack == tail;
    if needs_signal && checked() {
        stats.drained += 1;
        if let Some(p) = proof {
            if ANSWERS.confirm(p) {
                stats.direct += 1;
                needs_signal = false;
            } else {
                stats.changed += 1;
            }
        }
    }
    if (req.method == 0x510 && pair.next_receiver(false).is_some()) || needs_signal {
        // Service routing and signal delivery still require the gate.
        stats.handovers += 1;
        let sample = (req.method == 0x510 && reply.1 != 0 && start < end).then_some((start, end));
        return Outcome::Service(Submitted { reply, cursors }, sample);
    }
    // A drained ACK reaches this point only after its delivery proof.
    returned(
        job,
        reply,
        req.method == 0x511 && head == ack && ack == tail,
    )
}

fn returned(job: &mut Job, reply: Reply, candidate: bool) -> Outcome {
    let [s, a, b, ..] = machine::OUTPUTS;
    job.frame.regs[s] = reply.0 as u64;
    job.frame.regs[a] = reply.1;
    job.frame.regs[b] = reply.2;
    Outcome::Returned {
        resumable: candidate && reply.0 == 0,
    }
}

// Successful submit spans only. No other CPU writes this lane. Publish
// the end last and reject a peer that has already advanced to another
// interval. Non-empty local intervals have strictly increasing ends.
#[repr(align(128))]
struct Lane {
    tid: AtomicU64,
    start: AtomicU64,
    end: AtomicU64,
}
static SAMPLES: [Lane; MAX_CPUS] = [const {
    Lane {
        tid: AtomicU64::new(0),
        start: AtomicU64::new(0),
        end: AtomicU64::new(0),
    }
}; MAX_CPUS];

#[derive(Clone, Copy)]
pub(super) struct Stats {
    attempts: u64,
    local: u64,
    ticks: u64,
    errors: u64,
    accepted: u64,
    acks: u64,
    handovers: u64,
    drained: u64,
    direct: u64,
    changed: u64,
    pair: [Run; 2],
}
impl Stats {
    pub(super) const ZERO: Self = Self {
        attempts: 0,
        local: 0,
        ticks: 0,
        errors: 0,
        accepted: 0,
        acks: 0,
        handovers: 0,
        drained: 0,
        direct: 0,
        changed: 0,
        pair: [EMPTY; 2],
    };
    pub(super) fn record(&mut self, app: &Process, here: Run) {
        if self.pair[0].end != 0 {
            return;
        }
        let lane = &SAMPLES[here.cpu];
        lane.end.store(0, Release);
        lane.tid.store(here.tid, Release);
        lane.start.store(here.start, Release);
        lane.end.store(here.end, Release);
        for c in app
            .boot
            .cpus()
            .filter(|c| c.flags & 2 != 0 && c.index as usize != here.cpu)
        {
            let cpu = c.index as usize;
            let peer = &SAMPLES[cpu];
            let end = peer.end.load(Acquire);
            if end <= here.start {
                continue;
            }
            let start = peer.start.load(Acquire);
            let tid = peer.tid.load(Acquire);
            if tid != here.tid && start < here.end && end == peer.end.load(Acquire) {
                self.pair = [
                    here,
                    Run {
                        cpu,
                        tid,
                        start,
                        end,
                    },
                ];
                return;
            }
        }
    }
    pub(super) fn report(&self, cpu: usize) {
        let mode = match INIT.get().unwrap().queue {
            Policy::Gate => "gate",
            Policy::Local => "local",
            policy @ (Policy::Checked | Policy::AckOnly) => {
                log(format_args!(
                    "GLENDA:NATIVE_ACK cpu={cpu} drained={} direct={} changed={}",
                    self.drained, self.direct, self.changed
                ));
                if policy == Policy::Checked {
                    "checked"
                } else {
                    "ack-only"
                }
            }
        };
        log(format_args!(
            "GLENDA:NATIVE_QUEUE cpu={cpu} mode={mode} attempts={} local={} ticks={} errors={} accepted={} acks={} gate={}",
            self.attempts,
            self.local,
            self.ticks,
            self.errors,
            self.accepted,
            self.acks,
            self.handovers
        ));
        let [a, b] = self.pair;
        if a.end != 0 {
            log(format_args!(
                "GLENDA:NATIVE_SEND a={},{},{},{} b={},{},{},{}",
                a.cpu, a.tid, a.start, a.end, b.cpu, b.tid, b.start, b.end
            ));
        }
    }
}
