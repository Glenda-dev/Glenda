//! Serialized policy entry, owned by the CPU handling the event. The ENV
//! control page and transitive loan are single-writer, not CPU-affine.
//! Decisions leave this module as private register snapshots.
use super::*;
use execution::Receipt;
use stats::Witness;

pub(super) enum Return {
    Start,
    Wake,
    Thread(Receipt),
    Cancelled,
}

pub(super) struct Policy {
    pub(super) last: usize,
    pub(super) witness: Witness,
    owners: Owners,
    running: u64,
    cursor: usize,
    credit: [u64; SLOTS],
    pending: [[u64; 2]; SLOTS],
}

impl Policy {
    pub(super) const fn new() -> Self {
        Self {
            last: MAX_CPUS,
            witness: Witness::new(),
            owners: Owners::new(),
            running: 0,
            cursor: 0,
            credit: [0; SLOTS],
            pending: [[0; 2]; SLOTS],
        }
    }

    fn release(&mut self, slot: usize) {
        LIVE[slot].store(0, Release);
        self.running &= !(1 << (slot - 1));
    }

    fn retired(&mut self) {
        let mut cancelled = CANCELLED.swap(0, AcqRel);
        while cancelled != 0 {
            let slot = cancelled.trailing_zeros() as usize + 1;
            cancelled &= cancelled - 1;
            self.owners.cancel(slot);
            self.release(slot);
            self.pending[slot] = [0; 2];
            self.credit[slot] = 0;
        }
    }

    fn free(&mut self, d: &Domain) -> Check<usize> {
        for _ in 0..d.count {
            let cpu = d.ids[self.cursor];
            self.cursor = (self.cursor + 1) % d.count;
            if !LANES[cpu].occupied.load(Acquire) {
                return Ok(cpu);
            }
        }
        Err("no free execution lane")
    }

    fn issue(
        &mut self,
        from: usize,
        to: usize,
        slot: usize,
        d: &Domain,
        p: Option<&Record>,
    ) -> Check {
        let ctx = CONTEXTS.lock()[slot];
        let tid = ctx.identity[0];
        if ctx.root == 0 || ctx.saved != 0 || tid == 0 {
            return Err("invalid resident execution context");
        }
        let local = if let Some(page) = p
            && page[325] & (1 << (slot - 1)) != 0
        {
            if [456, 457, 463, 464].iter().any(|&n| page[n] >= 32)
                || (458..463).any(|i| page[458..i].contains(&page[i]))
            {
                return Err("invalid local call descriptor");
            }
            let group = page[328 + slot - 1];
            Some(Local {
                number: page[456] as usize,
                result: page[457] as usize,
                tid_op: page[458],
                pid_op: page[459],
                parent: ctx.identity[1],
                parent_op: page[460],
                time_op: page[461],
                cpu_op: page[462],
                first: page[463] as usize,
                second: page[464] as usize,
                clocks: page[465],
                pid: if group == 0 { tid } else { group },
                version: LOCAL_EPOCH.load(Acquire),
            })
        } else {
            None
        };
        let now = machine::ticks();
        let remaining = &mut self.credit[slot];
        if *remaining == 0 {
            *remaining = d.hz / 100;
        }
        let grant = self
            .owners
            .issue(slot, tid, ctx.root, to, now.saturating_add(*remaining))?;
        LIVE[slot].store(grant.decision, Release);
        self.running |= 1 << (slot - 1);
        LANES[to].submit(
            from,
            to,
            Work::Execute(Run {
                grant,
                frame: ctx.frame,
                local,
            }),
        )
    }

    fn publish(&mut self, cpu: usize, slot: usize, d: &Domain, p: &Record) -> Check {
        let mut offered = p[322];
        let selected = 1 << (slot - 1);
        if (offered | selected) & self.running != 0
            || offered & selected != 0
            || offered.count_ones() as u64 >= p[320]
        {
            return Err("overlapping policy decisions");
        }
        // Ordinary returns retain locality. On explicit scheduling points
        // rotate among eligible idle CPUs, independently of startup order.
        let target = if p[326] != 0 && p[455] == 0 && p[320] > 1 {
            self.free(d)?
        } else {
            cpu
        };
        self.issue(cpu, target, slot, d, Some(p))?;
        while offered != 0 {
            let next = offered.trailing_zeros() as usize + 1;
            offered &= offered - 1;
            let target = self.free(d)?;
            self.issue(cpu, target, next, d, Some(p))?;
        }
        Ok(())
    }

    pub(super) fn service(
        &mut self,
        host: &Host,
        cpu: usize,
        d: &Domain,
        input: Return,
    ) -> Check<bool> {
        let stats = &LANES[cpu].stats;
        let mut op = 3;
        let mut args = [0; 4];
        let mut elapsed = 0;
        let mut local = 0;
        match input {
            Return::Cancelled => return Ok(false),
            Return::Start => op = 1,
            Return::Wake => {}
            Return::Thread(Receipt {
                job,
                span,
                trap,
                user,
                system,
                interrupted,
            }) => {
                let g = job.grant;
                let slot = g.slot;
                if !self.owners.owns(g) || LIVE[slot].load(Acquire) != g.decision {
                    return Ok(false);
                }
                if g.cpu != cpu {
                    return Err("wrong receipt CPU");
                }
                self.owners.collect(g, g)?;
                self.release(slot);
                self.witness.record(cpu, d, span);
                let mut frames = CONTEXTS.lock();
                let ctx = &mut frames[slot];
                if ctx.root != g.root || ctx.saved != 0 || ctx.identity[0] != g.tid {
                    return Err("changed owner of live execution grant");
                }
                ctx.frame = job.frame;
                drop(frames);
                host.vm
                    .lock()
                    .select(g.root)
                    .map_err(|_| "receipt address space")?;
                host.slot.store(slot as u64, Relaxed);
                host.user_ticks.fetch_add(user, Relaxed);
                self.credit[slot] = self.credit[slot].saturating_sub(user.saturating_add(system));
                let pending = &mut self.pending[slot];
                pending[0] += user;
                pending[1] += system;
                let mut retry = false;
                match trap {
                    Trap::Timer => {
                        if interrupted && self.credit[slot] != 0 {
                            retry = true;
                        } else {
                            self.credit[slot] = 0;
                            host.timers.fetch_add(1, Relaxed);
                        }
                    }
                    Trap::Syscall => op = 2,
                    Trap::Exception { cause, value } => {
                        op = 4;
                        args = [value, 0, 0, cause];
                    }
                    Trap::Fault {
                        address,
                        write,
                        execute,
                    } => {
                        if write && !execute {
                            if let Ok(private) = host.vm.lock().cow(address & !(PAGE - 1)) {
                                stats.copied.fetch_add(u64::from(private), Relaxed);
                                retry = true;
                            }
                        }
                        if !retry {
                            op = 4;
                            args = [address, write as u64, execute as u64, 0];
                        }
                    }
                }
                if retry && self.credit[slot] != 0 {
                    self.issue(cpu, cpu, slot, d, None)?;
                    return Ok(false);
                }
                elapsed = host.scale.nanos(pending[0]) + 1;
                local = host.scale.nanos(pending[1]);
                *pending = [0; 2];
            }
        }

        loop {
            let remote = host.remote.lock().is_some();
            let available = if remote {
                1
            } else {
                d.cpus()
                    .iter()
                    .filter(|&&i| !LANES[i].occupied.load(Acquire))
                    .count()
            };
            host.transfer(false);
            // SAFETY: The ticket lock protects ENV and all nested service
            // stacks. This short borrow ends before entering trusted code.
            unsafe {
                let page = &mut *(control(ENV) as *mut Record);
                page[455] = 0;
                page[320..328].copy_from_slice(&[
                    available as u64,
                    self.running,
                    0,
                    elapsed,
                    cpu as u64,
                    0,
                    0,
                    local,
                ]);
            }
            stats.services.fetch_add(1, Relaxed);
            let result = host.call(ENV, op, args);
            host.transfer(true);
            self.retired();
            // SAFETY: ENV returned and no other core can invoke it before
            // this policy lease is released. Workers receive copied data.
            let p = unsafe { &*(control(ENV) as *const Record) };
            match result {
                0 => {
                    let slot = host.slot.load(Relaxed) as usize;
                    if !(1..SLOTS).contains(&slot) {
                        return Err("bad selected task");
                    }
                    if remote && slot != 1 {
                        let mut frames = CONTEXTS.lock();
                        if frames[slot].root == frames[1].root {
                            let done = host
                                .remote
                                .lock()
                                .as_mut()
                                .ok_or("remote worker")?
                                .select(&mut host.vm.lock(), &mut frames[slot])?;
                            args = [0; 4];
                            op = if done { 2 } else { 3 };
                            elapsed = 0;
                            local = 0;
                            continue;
                        }
                    }
                    self.publish(cpu, slot, d, p)?;
                }
                1 => return Ok(true),
                2 => {
                    // When all ordinary work is blocked, retain exactly
                    // one timed poll. A running lease otherwise supplies
                    // its own scheduling boundary.
                    if self.running == 0 {
                        let delta = p[8].saturating_sub(host.nanos()).min(5_000_000);
                        let until = machine::ticks().saturating_add(host.scale.ticks_ceil(delta));
                        LANES[cpu].submit(cpu, cpu, Work::Poll(until))?;
                    }
                }
                error => {
                    log(format_args!(
                        "GLENDA:DISPATCH cpu={cpu} op={op} error={error}"
                    ));
                    return Err("environment dispatch");
                }
            }
            return Ok(false);
        }
    }
}
