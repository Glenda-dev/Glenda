//! Parallel user intervals only. The boot CPU remains the sole owner of
//! the Persona control page, syscall dispatcher and VM mutations. Shared
//! translations are stable until every participating CPU has returned.
use super::*;
use crate::smp::user::{self, PEERS, Ticket};

#[derive(Default)]
pub(super) struct Group {
    deadline: u64,
    batches: u64,
    completed: u64,
    preempted: u64,
    overlap: u64,
    peak: usize,
    waited: u64,
    running: u64,
}

impl Group {
    pub fn new(host: &Host) -> Self {
        let peers = if host.remote.lock().is_some() {
            0
        } else {
            user::peers()
        };
        // SAFETY: The environment has not yet received the initial request.
        unsafe {
            (control(ENV) as *mut u64).add(320).write(peers as u64);
        }
        Self::default()
    }

    pub fn arm(&mut self, deadline: u64) {
        self.deadline = deadline;
    }

    pub fn offered(&self, hz: u64) -> bool {
        // Do not issue new work when less than two idle wake intervals
        // remain in the existing dispatch CPU quantum.
        // SAFETY: Only the dispatch CPU owns the returned ENV page.
        let p = unsafe { &*(control(ENV) as *const Record) };
        p[320] != 0 && p[321] != 0 && self.deadline.saturating_sub(machine::ticks()) > hz / 500
    }

    pub fn pending() -> (u64, [u64; 4]) {
        // SAFETY: The synchronous call has returned and surrendered the page.
        let p = unsafe { &*(control(ENV) as *const Record) };
        (p[8], [p[9], p[10], p[11], p[12]])
    }

    pub fn run(
        &mut self,
        host: &Host,
        slot: usize,
        root: u64,
        copied: &mut u64,
    ) -> Result<Option<(Trap, u64)>, &'static str> {
        // SAFETY: No ENV calls, nested or otherwise, until all threads stop.
        let p = unsafe { &mut *(control(ENV) as *mut Record) };
        let mut mask = core::mem::take(&mut p[321]);
        if mask == 0 || p[320] == 0 {
            return Ok(None);
        }
        if mask & (1 << (slot - 1)) != 0 || p[320] > PEERS as u64 || p[322] != 0 {
            return Err("invalid peer schedule");
        }
        let mut tickets: [Option<Ticket>; PEERS] = [const { None }; PEERS];
        let frames = CONTEXTS.lock();
        let bsp_tid = frames[slot].identity[0];
        let mut bsp = frames[slot].frame;
        let mut count = 0;
        while mask != 0 && count < p[320] as usize {
            let next = mask.trailing_zeros() as usize + 1;
            mask &= mask - 1;
            let ctx = &frames[next];
            if ctx.root != root
                || ctx.saved != 0
                || ctx.identity[0] == bsp_tid
                || tickets.iter().flatten().any(|t| t.tid() == ctx.identity[0])
            {
                return Err("invalid peer context");
            }
            tickets[count] = Some(Ticket::issue(
                count,
                next,
                ctx.identity[0],
                root,
                self.deadline,
                &ctx.frame,
            )?);
            count += 1;
        }
        drop(frames);
        for t in tickets.iter().flatten() {
            t.publish()
        }
        let start = machine::ticks();
        // SAFETY: Every CPU runs a distinct frame and uses the same pinned
        // translation root. Concurrent writes target user pages only.
        let trap = unsafe { tasks::run(&mut bsp, root) };
        let end = machine::ticks();
        let mut latest = start;
        let mut earliest = end;
        let mut elapsed = end - start;
        let mut results = [None; PEERS];
        for (i, t) in tickets.into_iter().flatten().enumerate() {
            let (peer, cpu, tid) = (t.slot(), t.cpu(), t.tid());
            let mut frame = Frame::new(0, 0);
            let sample = t.collect(&mut frame).unwrap_or_else(|e| fail(e));
            latest = latest.max(sample.start);
            earliest = earliest.min(sample.end);
            CONTEXTS.lock()[peer].frame = frame;
            elapsed += sample.end - sample.start;
            self.running += sample.end - sample.start;
            results[i] = Some((peer, cpu, tid, sample));
        }
        self.waited += machine::ticks() - end;
        CONTEXTS.lock()[slot].frame = bsp;
        // Only now can COW publish a replacement mapping. Other traps
        // remain pending until the Persona selects that thread again.
        let record = count + 1 > self.peak && earliest > latest;
        for (i, (peer, cpu, tid, sample)) in results.into_iter().flatten().enumerate() {
            let mut data = [
                peer as u64,
                host.scale.nanos(sample.end - sample.start),
                0,
                0,
                0,
                0,
                0,
            ];
            match sample.trap {
                Trap::Timer => self.preempted += 1,
                Trap::Syscall => data[2] = 2,
                Trap::Exception { cause, value } => {
                    data[2..].copy_from_slice(&[4, value, 0, 0, cause])
                }
                Trap::Fault {
                    address,
                    write,
                    execute,
                } => {
                    if write
                        && !execute
                        && let Ok(private) = host.vm.lock().cow(address & !(PAGE - 1))
                    {
                        *copied += u64::from(private);
                    } else {
                        data[2..].copy_from_slice(&[4, address, write as u64, execute as u64, 0]);
                    }
                }
            }
            let off = 324 + 7 * i;
            p[off..off + 7].copy_from_slice(&data);
            if record {
                detail(format_args!(
                    "GLENDA:USER_PEER batch={} cpu={cpu} slot={peer} tid={tid} start={} end={}",
                    self.batches, sample.start, sample.end
                ));
            }
        }
        if record {
            self.peak = count + 1;
            detail(format_args!(
                "GLENDA:USER_GROUP batch={} width={} slot={slot} tid={bsp_tid} root={root:#x} start={start} end={end}",
                self.batches, self.peak
            ));
        }
        p[322] = count as u64;
        p[323] = host.scale.nanos(end - start) + 1;
        self.overlap += earliest.saturating_sub(latest);
        self.batches += 1;
        self.completed += count as u64;
        Ok(Some((trap, elapsed)))
    }

    pub fn finish(&self, host: &Host) {
        user::stop();
        detail(format_args!(
            "GLENDA:USER_SMP batches={} completed={} timers={} peak={} overlap_ns={} peer_ns={} join_ns={}",
            self.batches,
            self.completed,
            self.preempted,
            self.peak.max(1),
            host.scale.nanos(self.overlap),
            host.scale.nanos(self.running),
            host.scale.nanos(self.waited)
        ));
    }
}

/// The temporary service hierarchy normally omits secondary stacks.
/// Map only each admitted AP stack, never its adjacent startup-local area.
#[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
pub(super) fn map_stacks(boot: &BootInfo<'_>, tables: &mut Tables) -> Result<(), &'static str> {
    for cpu in boot.cpus().filter(|c| c.flags == 2).take(PEERS) {
        let base = cpu
            .stack_top
            .checked_sub(cpu.stack_bytes)
            .ok_or("AP stack range")?;
        let region = boot
            .memory()
            .find(|r| {
                r.kind == glenda_core::boot::BOOTSTRAP
                    && r.va <= base
                    && cpu.stack_top - r.va <= r.bytes
                    && r.flags == 3
                    && r.attr == 0
            })
            .ok_or("AP stack memory")?;
        if region.va < boot.first_sp() && boot.first_sp() - region.va <= region.bytes {
            continue;
        }
        tables.map(
            tables.root,
            base,
            region.pa + (base - region.va),
            cpu.stack_bytes,
            3,
            0,
        )?;
    }
    Ok(())
}
