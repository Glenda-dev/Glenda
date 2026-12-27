//! Serialized policy entry, temporarily borrowed by any worker. The ENV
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
    pub(super) sender: [Option<Producer<'static, Work>>; MAX_CPUS],
    pub(super) receiver: [Option<Consumer<'static, Completion>>; MAX_CPUS],
    pub(super) drain: usize,
    pub(super) last: usize,
    pub(super) witness: Witness,
    pub(super) refills: u64,
    pub(super) accepted: u64,
    pub(super) peak: usize,
    owners: Owners,
    running: u64,
    cursor: usize,
    credit: [u64; SLOTS],
    pending: [[u64; 2]; SLOTS],
}

impl Policy {
    pub(super) const fn new() -> Self {
        Self {
            sender: [const { None }; MAX_CPUS],
            receiver: [const { None }; MAX_CPUS],
            drain: 0,
            last: MAX_CPUS,
            witness: Witness::new(),
            refills: 0,
            accepted: 0,
            peak: 0,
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

    pub(super) fn drained(&self) -> bool {
        self.running == 0
            && CANCELLED.load(Acquire) == 0
            && LIVE.iter().all(|active| active.load(Acquire) == 0)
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
        // Prefer an unoccupied CPU. Further permits are queued locally
        // in round-robin order only after every CPU has work in flight.
        for occupancy in 0..d.depth {
            for _ in 0..d.count {
                let cpu = d.ids[self.cursor];
                self.cursor = (self.cursor + 1) % d.count;
                if cycle::enabled(cpu) && LANES[cpu].occupied.load(Acquire) == occupancy {
                    return Ok(cpu);
                }
            }
        }
        Err("no free execution lane")
    }

    fn issue(&mut self, to: usize, slot: usize, d: &Domain, p: Option<&Record>) -> Check {
        let ctx = {
            #[cfg(debug_assertions)]
            let _scope = audit::context(self.last)?;
            let frames = CONTEXTS.lock();
            frames[slot]
        };
        let tid = ctx.identity[0];
        if ctx.root == 0 || ctx.saved != 0 || tid == 0 {
            return Err("invalid resident execution context");
        }
        let local = if let Some(page) = p
            && d.local
            && page[325] & (1 << (slot - 1)) != 0
        {
            if [456, 457, 463, 464].iter().any(|&n| page[n] >= 32)
                || (458..463).any(|i| page[458..i].contains(&page[i]))
            {
                return Err("invalid local call descriptor");
            }
            let group = page[328 + slot - 1];
            let mut values = [0; 4];
            if d.values && page[470] & (1 << (slot - 1)) != 0 {
                for (i, word) in page[466..470].iter().copied().enumerate() {
                    let op = word >> 32;
                    if op == 0
                        || page[458..463].contains(&op)
                        || values[..i].iter().any(|&v| v >> 32 == op)
                    {
                        return Err("invalid immediate operation");
                    }
                    values[i] = word;
                }
            }
            let empty_op = if d.negative { page[489] } else { 0 };
            if empty_op != 0 {
                let number = empty_op >> 32;
                if number == 0 || page[458..463].contains(&number)
                    || values.iter().any(|&v| v >> 32 == number)
                {
                    return Err("invalid negative lookup operation");
                }
            }
            Some(Local {
                empty_op,
                values,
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
        let grant = self.owners.issue(
            slot,
            tid,
            ctx.root,
            to,
            now.saturating_add((d.hz / 100) * (d.depth as u64 + 1)),
        )?;
        LIVE[slot].store(grant.decision, Release);
        self.running |= 1 << (slot - 1);
        LANES[to].submit(
            self.sender[to].as_mut().ok_or("CPU sender unavailable")?,
            self.last,
            to,
            Work::Execute(Run {
                budget: *remaining,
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
        let target = if p[396] != 0 {
            let id = (p[396] - 1) as usize;
            if !d.cpus().contains(&id) || !cycle::enabled(id) || LANES[id].occupied.load(Acquire) >= d.depth {
                return Err("unavailable policy CPU");
            }
            id
        } else if p[326] != 0 && p[455] == 0 && p[320] > 1 {
            self.free(d)?
        } else {
            cpu
        };
        self.issue(target, slot, d, Some(p))?;
        while offered != 0 {
            let next = offered.trailing_zeros() as usize + 1;
            offered &= offered - 1;
            let target = self.free(d)?;
            self.issue(target, next, d, Some(p))?;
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
        #[cfg(debug_assertions)]
        let _turn = audit::service(self.last)?;
        let result = self.apply(host, cpu, d, input)?;
        #[cfg(debug_assertions)]
        self.verify(d)?;
        Ok(result)
    }

    #[cfg(debug_assertions)]
    fn verify(&self, d: &Domain) -> Check {
        // Only the policy owner can change credits, reserve capacity or
        // invalidate a grant. A poll or a withdrawn permit can still
        // occupy a slot until its terminal receipt arrives.
        let mut issued = [0usize; MAX_CPUS];
        for slot in 1..SLOTS {
            let live = LIVE[slot].load(Acquire);
            let running = self.running & (1 << (slot - 1)) != 0;
            match self.owners.current(slot) {
                None if live == 0 && !running => {}
                Some(g)
                    if running && live == g.decision && g.slot == slot
                        && g.decision & 255 == g.cpu as u64
                        && d.cpus().contains(&g.cpu)
                        && (1..=d.hz / 100).contains(&self.credit[slot]) =>
                {
                    issued[g.cpu] += 1;
                }
                _ => return Err("invalid resident grant ledger"),
            }
        }
        for &id in d.cpus() {
            let occupied = LANES[id].occupied.load(Acquire);
            if issued[id] > occupied || occupied > d.depth {
                return Err("inconsistent resident lane capacity");
            }
        }
        if CANCELLED.load(Acquire) != 0 {
            return Err("unretired cancellation");
        }
        Ok(())
    }

    fn apply(&mut self, host: &Host, cpu: usize, d: &Domain, input: Return) -> Check<bool> {
        // Attribute service work to the actual executor. The receipt CPU
        // remains the origin for the frame, rseq and dispatch accounting.
        let stats = &LANES[self.last].stats;
        // A supplemental selection has no receipt, user interval or
        // arguments. Its CPU is a free destination for rseq, not the
        // origin of the receipt settled by the first policy entry.
        let mut cpu = cpu;
        let mut selections = 1;
        let mut op = 3;
        let mut args = [0; 4];
        let mut elapsed = 0;
        let mut local = 0;
        let mut expired = false;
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
                cycle::collect(g, interrupted, &trap, job.frame.pc)?;
                self.release(slot);
                let redirected = RESELECT[slot].load(Acquire) == g.decision;
                self.witness.record(cpu, d, span);
                #[cfg(debug_assertions)]
                let frame_scope = audit::context(self.last)?;
                let mut frames = CONTEXTS.lock();
                let ctx = &mut frames[slot];
                if ctx.root != g.root || ctx.saved != 0 || ctx.identity[0] != g.tid {
                    return Err("changed owner of live execution grant");
                }
                ctx.frame = job.frame;
                drop(frames);
                #[cfg(debug_assertions)]
                drop(frame_scope);
                host.vm
                    .lock()
                    .select(g.root)
                    .map_err(|_| "receipt address space")?;
                host.slot.store(slot as u64, Relaxed);
                self.credit[slot] = self.credit[slot].saturating_sub(user.saturating_add(system));
                let pending = &mut self.pending[slot];
                pending[0] += user;
                pending[1] += system;
                let mut retry = false;
                match trap {
                    Trap::Timer => {
                        if redirected {
                            // A queued grant may have never entered user mode.
                        } else if interrupted && self.credit[slot] != 0 {
                            retry = true;
                        } else {
                            self.credit[slot] = 0;
                            stats.charged.fetch_add(1, Relaxed);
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
                expired = self.credit[slot] == 0;
                if retry && !expired && !redirected {
                    self.issue(cpu, slot, d, None)?;
                    return Ok(false);
                }
                elapsed = host.scale.nanos(pending[0]) + 1;
                local = host.scale.nanos(pending[1]);
                *pending = [0; 2];
            }
        }

        loop {
            let remote = host.remote.lock().is_some();
            cycle::conflict(remote);
            let mut available = 0;
            let mut eligible = [0u64; 4];
            for &i in d.cpus() {
                if !cycle::enabled(i) { continue; }
                let free = if remote {
                    usize::from(i == cpu)
                } else {
                    d.depth - LANES[i].occupied.load(Acquire)
                };
                if free != 0 {
                    eligible[i / 64] |= 1 << (i % 64);
                    available += free;
                }
            }
            host.transfer(false);
            // SAFETY: The ticket lock protects ENV and all nested service
            // stacks. This short borrow ends before entering trusted code.
            unsafe {
                let page = &mut *(control(ENV) as *mut Record);
                cycle::offer(page, remote, cpu);
                // Word 398 is a one-entry request/reply. The auxiliary
                // path is never offered during remote or CPU control.
                page[398] = u64::from(
                    page[492] == 1 && selections < d.selections && available > 1,
                );
                page[455] = 0;
                page[473] = d.wake;
                page[488..492].fill(0);
                #[cfg(target_arch = "riscv64")]
                {
                    page[493] = u64::from(machine::plic::owner::runtime::asynchronous() && !remote);
                    if page[493] != 0 {
                        page[398] = 0;
                    }
                }
                if d.negative && d.local {
                    page[488] = 1 + u64::from(cfg!(debug_assertions));
                }
                page[392..396].copy_from_slice(&eligible);
                page[396] = 0;
                page[397] = u64::from(expired);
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
            #[cfg(target_arch = "riscv64")]
            let _io_scope = machine::plic::owner::runtime::scope(self.last, cpu);
            #[cfg(target_arch = "aarch64")]
            let _io_scope = machine::block_irq::runtime::scope(self.last);
            #[cfg(target_arch = "riscv64")]
            barrier::enter(host);
            let result = host.call(ENV, op, args);
            #[cfg(target_arch = "riscv64")]
            barrier::turn(host, result);
            #[cfg(any(target_arch = "riscv64", target_arch = "aarch64"))]
            drop(_io_scope);
            host.transfer(true);
            self.retired();
            if cycle::draining(cpu) {cycle::conflict(host.remote.lock().is_some());}
            // SAFETY: ENV returned and no other core can invoke it before
            // this policy lease is released. Workers receive copied data.
            let p = unsafe { &*(control(ENV) as *const Record) };
            if d.negative && d.local {
                INTEREST.release(p[490]);
                #[cfg(debug_assertions)]
                if !INTEREST.consistent(p[491]) {
                    return Err("wait interest diverged from policy");
                }
            }
            if p[472] != 0 {
                stats.direct.fetch_add(1, Relaxed);
            }
            if p[474] != 0 {
                stats.notified.fetch_add(1, Relaxed);
            }
            if p[475] != 0 {
                stats.rechecked.fetch_add(1, Relaxed);
            }
            match result {
                0 => {
                    let slot = host.slot.load(Relaxed) as usize;
                    if !(1..SLOTS).contains(&slot) {
                        return Err("bad selected task");
                    }
                    if remote && slot != 1 {
                        #[cfg(debug_assertions)]
                        let _scope = audit::context(self.last)?;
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
                            expired = false;
                            elapsed = 0;
                            local = 0;
                            continue;
                        }
                    }
                    self.publish(cpu, slot, d, p)?;
                    if selections > 1 {
                        self.accepted += 1;
                    }
                    // A wake may leave runnable threads that could not
                    // be offered as bare frames (affinity, signal, TLS,
                    // registered waits). Re-enter the full scheduler for
                    // each one, never replay the completed trap. A probe
                    // that finds no eligible slot ends this bounded turn.
                    if !remote
                        && selections < d.selections
                        && p[398] == 2
                        && p[326] == 1
                        && p[483] == 0
                        && d.cpus().iter().any(|&id| {
                            cycle::enabled(id) && LANES[id].occupied.load(Acquire) == 0
                        })
                    {
                        cycle::advance(p, host, d)?;
                        cpu = self.free(d)?;
                        op = 3;
                        args = [0; 4];
                        elapsed = 0;
                        local = 0;
                        expired = false;
                        self.refills += 1;
                        selections += 1;
                        self.peak = self.peak.max(selections);
                        continue;
                    }
                }
                1 => return Ok(true),
                2 => {
                    // When all ordinary work is blocked, retain exactly
                    // one timed poll. A running lease otherwise supplies
                    // its own scheduling boundary.
                    if self.running == 0 {
                        // 492 changes from offer (1) to clock-only reply (2)
                        // only if ENV ruled out independent wake sources.
                        let now = machine::ticks();
                        let retry = now.saturating_add(host.scale.ticks_ceil(5_000_000));
                        let deadline = host.scale.ticks_ceil(p[8]);
                        let until = if p[492] == 2 && !remote && deadline != u64::MAX {
                            deadline
                        } else {
                            deadline.min(retry)
                        };
                        let id=if cycle::enabled(cpu){cpu}else{self.free(d)?};
                        LANES[id].submit(
                            self.sender[id].as_mut().ok_or("CPU sender unavailable")?,
                            self.last,
                            id,
                            Work::Poll(until),
                        )?;
                    }
                }
                error => {
                    log(format_args!(
                        "GLENDA:DISPATCH cpu={cpu} op={op} error={error}"
                    ));
                    return Err("environment dispatch");
                }
            }
            cycle::advance(p, host, d)?;
            return Ok(false);
        }
    }
}
