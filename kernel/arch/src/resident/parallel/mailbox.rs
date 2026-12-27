//! Per-CPU request and completion channels for one non-reentrant Persona
//! instance. A producer never waits for room: admission reserves space
//! for both halves of the exchange. Any runnable worker can help. A turn
//! consumes a bounded number of receipts, fairly across source queues.
use super::*;
use core::sync::atomic::fence;

static QUIET: AtomicUsize = AtomicUsize::new(0);
static DRAINED: AtomicBool = AtomicBool::new(false);

pub(super) struct Completion {
    at: u64,
    result: Return,
}

pub(super) struct Duplex {
    grants: Queue<Work, { DEPTH + 1 }>,
    receipts: Queue<Completion, { DEPTH + 1 }>,
}

pub(super) struct Channels {
    inbox: Consumer<'static, Work>,
    outbox: Producer<'static, Completion>,
}

impl Duplex {
    pub(super) const fn new() -> Self {
        Self {
            grants: Queue::new(),
            receipts: Queue::new(),
        }
    }

    pub(super) fn split(&'static mut self, p: &mut Policy, cpu: usize) -> Channels {
        let (sender, inbox) = self.grants.split();
        let (outbox, receiver) = self.receipts.split();
        p.sender[cpu] = Some(sender);
        p.receiver[cpu] = Some(receiver);
        Channels { inbox, outbox }
    }
}

impl Policy {
    fn collect(&mut self, d: &Domain) -> Check<Option<(usize, Completion)>> {
        for id in self.capacity.sources(d.online, self.drain) {
            let lane = &LANES[id];
            if lane.pending.load(Acquire) == 0 {
                continue;
            }
            self.drain = (id + 1) % MAX_CPUS;
            let item = self.receiver[id]
                .as_mut()
                .and_then(Consumer::dequeue)
                .ok_or("empty CPU completion queue")?;
            lane.pending.fetch_sub(1, AcqRel);
            lane.stats.delivery.received.fetch_add(1, Relaxed);
            let remaining = self.capacity.collect(id)?;
            debug_assert_eq!(lane.occupied.load(Relaxed), remaining + 1);
            lane.occupied.store(remaining, Release);
            return Ok(Some((id, item)));
        }
        Ok(None)
    }

    fn serve(&mut self, host: &Host, cpu: usize, d: &Domain) -> Check {
        #[cfg(any(target_arch = "riscv64", target_arch = "aarch64", target_arch = "x86_64"))]
        barrier::lease();
        let stats = &LANES[cpu].stats;
        let start = machine::ticks();
        let mut count = 0;
        while count < d.batch {
            let Some((origin, completion)) = self.collect(d)? else {
                break;
            };
            // Activate the service page aliases on the actual service CPU.
            // The receipt's origin is unchanged even when another CPU helps.
            if self.last != cpu {
                machine::activate(d.root, d.low);
                self.last = cpu;
            }
            count += 1;
            let dwell = machine::ticks().saturating_sub(completion.at);
            LANES[origin].stats.delivery.dwell.fetch_add(dwell, Relaxed);
            if cpu != origin {
                stats.remote.fetch_add(1, Relaxed);
            }
            if self.service(host, origin, d, completion.result)? {
                finish(cpu, d)?;
                break;
            }
            SEALED.store(0, SeqCst);
            if !cycle::enabled(cpu) {
                break;
            }
        }
        if count > 0 {
            stats.drained.fetch_add(count as u64, Relaxed);
            stats.turns.fetch_add(1, Relaxed);
            stats.max_batch.fetch_max(count as u64, Relaxed);
            let elapsed = machine::ticks().wrapping_sub(start);
            stats.system.fetch_add(elapsed, Relaxed);
            stats.longest_turn.fetch_max(elapsed, Relaxed);
        }
        Ok(())
    }
}

// Called after releasing the instance. Paired SC fences order the unlock
// and the sleeper publication. A waiter either sees the free instance,
// sees a new grant, or its outstanding request is visible here. A single
// notification suffices, since the next owner scans all sources.
fn handoff(cpu: usize, d: &Domain, sources: capacity::Sources) -> Check {
    fence(SeqCst);
    if CLOSING.load(Acquire) {
        return Ok(());
    }
    for id in sources {
        let lane = &LANES[id];
        if id != cpu && lane.pending.load(SeqCst) != 0 && lane.sleeping.load(SeqCst) {
            if let Err(error) = lane.notify(id, d)
                && !CLOSING.load(Acquire)
            {
                return Err(error);
            }
            break;
        }
    }
    Ok(())
}

pub(super) fn start(host: &Host, cpu: usize, d: &Domain) -> Check {
    let mut p = POLICY.try_lock().ok_or("service busy at boot")?;
    p.last = cpu;
    if p.service(host, cpu, d, Return::Start)? {
        return finish(cpu, d);
    }
    SEALED.store(0, SeqCst);
    let sources = p.capacity.sources(d.online, p.drain);
    drop(p);
    handoff(cpu, d, sources)
}

impl Channels {
    // Only speculate when a peer is servicing a real request from this
    // CPU. A runnable grant always wins. Empty idle CPUs never poll.
    fn poll(lane: &Lane, limit: u64) {
        if limit == 0 || lane.pending.load(Acquire) == 0 || !POLICY.is_locked() {
            return;
        }
        let start = machine::ticks();
        let mut elapsed = 0;
        while elapsed < limit {
            if lane.ready.load(Acquire) != 0
                || lane.pending.load(Acquire) == 0
                || !POLICY.is_locked()
                || CLOSING.load(Acquire)
            {
                lane.stats.poll_hits.fetch_add(1, Relaxed);
                break;
            }
            core::hint::spin_loop();
            elapsed = machine::ticks().wrapping_sub(start);
        }
        let elapsed = machine::ticks().wrapping_sub(start);
        lane.stats.polls.fetch_add(1, Relaxed);
        lane.stats.poll_time.fetch_add(elapsed, Relaxed);
        lane.stats.system.fetch_add(elapsed, Relaxed);
    }

    pub(super) fn complete(&mut self, lane: &Lane, result: Return) -> Check {
        let item = Completion {
            at: machine::ticks(),
            result,
        };
        self.outbox
            .enqueue(item)
            .map_err(|_| "CPU completion capacity")?;
        let high = lane.pending.fetch_add(1, SeqCst) + 1;
        lane.stats.posted.fetch_add(1, Relaxed);
        lane.stats.peak_returns.fetch_max(high as u64, Relaxed);
        Ok(())
    }

    // No producer can issue more work after CLOSING. Discard unused
    // grants on their owning CPUs and publish one terminal receipt for
    // each, even when exit_group overtook a queued permit. The last
    // participant joins all senders before allowing any IPI target to
    // go offline. The firmware CPU has no special role here.
    pub(super) fn retire(
        &mut self,
        cpu: usize,
        lane: &Lane,
        cursor: &mut Cursor,
        d: &Domain,
    ) -> Check {
        while let Some(work) = self.inbox.dequeue() {
            if let Work::Execute(job) = work {
                cursor.admit(cpu, job.grant)?;
                if LIVE[job.grant.slot].load(Acquire) == job.grant.decision {
                    return Err("unwithdrawn permit at shutdown");
                }
            }
            if lane.ready.fetch_sub(1, AcqRel) == 0 {
                return Err("unpublished grant at shutdown");
            }
            self.complete(lane, Return::Cancelled)?;
        }
        if QUIET.fetch_add(1, AcqRel) + 1 == d.count {
            let mut p = POLICY.try_lock().ok_or("active service at shutdown")?;
            if !p.drained() {
                return Err("live authority at shutdown");
            }
            while let Some((id, _)) = p.collect(d)? {
                LANES[id].stats.delivery.discarded.fetch_add(1, Relaxed);
            }
            for &id in d.cpus() {
                let lane = &LANES[id];
                let stats = &lane.stats;
                if lane.occupied.load(Acquire) != 0
                    || p.capacity.used(id) != 0
                    || lane.ready.load(Acquire) != 0
                    || lane.pending.load(Acquire) != 0
                    || lane.executing.load(Acquire) != 0
                    || lane.reading.load(Acquire) != 0
                    || stats.delivery.admitted.load(Relaxed) != stats.posted.load(Relaxed)
                    || stats.posted.load(Relaxed) != stats.delivery.received.load(Relaxed)
                {
                    return Err("unbalanced CPU queue at shutdown");
                }
            }
            if p.capacity.view(None) != (d.online, d.count * d.depth) {
                return Err("unbalanced execution capacity");
            }
            #[cfg(any(target_arch = "riscv64", target_arch = "aarch64", target_arch = "x86_64"))]
            io::retired()?;
            drop(p);
            DRAINED.store(true, Release);
        } else {
            let start = machine::ticks();
            while !DRAINED.load(Acquire) {
                if machine::ticks().wrapping_sub(start) > d.hz.saturating_mul(5) {
                    return Err("CPU queues did not drain");
                }
                core::hint::spin_loop();
            }
        }
        Ok(())
    }

    pub(super) fn next(
        &mut self,
        host: &Host,
        cpu: usize,
        lane: &Lane,
        d: &Domain,
        previous: &mut u64,
    ) -> Check<Option<Work>> {
        loop {
            cycle::checkpoint(cpu, d)?;
            if CLOSING.load(SeqCst) {
                return Ok(None);
            }
            #[cfg(any(target_arch = "riscv64", target_arch = "aarch64", target_arch = "x86_64"))]
            if io::serve(cpu, d)? { continue; }
            if lane.pending.load(Acquire) != 0 {
                // The other permit already owns a receipt slot. At
                // depth two we can bypass at most one service attempt
                // before a peer must collect an actual receipt to refill.
                if d.work_first && lane.ready.load(Acquire) != 0 {
                    lane.stats.preferred.fetch_add(1, Relaxed);
                } else if let Some(mut service) = POLICY.try_lock() {
                    if CLOSING.load(Acquire) {
                        return Ok(None);
                    }
                    // An async loan can be published by the previous
                    // policy owner after our first mailbox check. Never
                    // enter a service that might join our own reservation.
                    #[cfg(any(target_arch = "riscv64", target_arch = "aarch64", target_arch = "x86_64"))]
                    let loan = io::offered(cpu);
                    #[cfg(not(any(target_arch = "riscv64", target_arch = "aarch64", target_arch = "x86_64")))]
                    let loan = false;
                    if !loan {
                        service.serve(host, cpu, d)?;
                    }
                    // Even a lock holder that did no service can be the
                    // last owner a pending peer observed before parking.
                    let sources = service.capacity.sources(d.online, service.drain);
                    drop(service);
                    handoff(cpu, d, sources)?;
                    if loan {
                        continue;
                    }
                    if CLOSING.load(Acquire) {
                        return Ok(None);
                    }
                } else if lane.ready.load(Acquire) != 0 {
                    lane.stats.deferred.fetch_add(1, Relaxed);
                }
            }
            if lane.ready.load(Acquire) != 0 {
                // A newly issued execution or long clock wait cannot
                // pass an earlier committed IO assignment.
                #[cfg(any(target_arch = "riscv64", target_arch = "aarch64", target_arch = "x86_64"))]
                if io::offered(cpu) {
                    continue;
                }
                lane.ready.fetch_sub(1, AcqRel);
                return self
                    .inbox
                    .dequeue()
                    .map(Some)
                    .ok_or("empty CPU grant queue");
            }
            if !cycle::enabled(cpu) { continue; }
            Self::poll(lane, d.poll_ticks);
            // A CPU with no executable grant can park while a peer owns
            // the nested service stack. There is no ticket to spin on.
            // Drop the previous claim BEFORE publishing a new sleep.
            // A sender observing the previous sleep can race this reset,
            // but its work was published before our SC recheck. A sender
            // observing this sleep either wins the claim or joins an IPI
            // already directed here. IRQs stay masked until wait_irq.
            lane.signalled.store(false, SeqCst);
            lane.sleeping.store(true, SeqCst);
            fence(SeqCst);
            #[cfg(any(target_arch = "riscv64", target_arch = "aarch64", target_arch = "x86_64"))]
            if io::offered(cpu) {
                lane.sleeping.store(false, SeqCst);
                continue;
            }
            let pending = lane.pending.load(SeqCst) != 0;
            if lane.ready.load(SeqCst) == 0
                && !CLOSING.load(SeqCst)
                && cycle::enabled(cpu)
                && (!pending || POLICY.is_locked())
            {
                #[cfg(debug_assertions)]
                let _park = audit::park(cpu)?;
                let begin = machine::ticks();
                *previous = 0;
                lane.stats.asleep.enter(begin);
                lane.stats.parks.fetch_add(1, Relaxed);
                if d.tickless {
                    smp::wait_notification(cpu)?;
                } else {
                    smp::idle(cpu, begin.saturating_add(d.hz / 10))?;
                }
                let counter = if pending {
                    &lane.stats.wait
                } else {
                    &lane.stats.idle
                };
                let end = machine::ticks();
                lane.stats.asleep.exit(end);
                counter.fetch_add(end.wrapping_sub(begin), Relaxed);
            }
            lane.sleeping.store(false, SeqCst);
        }
    }
}
