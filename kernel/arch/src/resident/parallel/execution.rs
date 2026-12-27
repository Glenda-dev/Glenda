//! Processor-local execution. Registers, translation state and timers stay
//! private until the receipt is complete. No service-page reference here.
use super::*;
use stats::Span;

pub(super) struct Receipt {
    pub(super) job: Run,
    pub(super) trap: Trap,
    pub(super) span: Span,
    pub(super) user: u64,
    pub(super) system: u64,
    pub(super) interrupted: bool,
}

// This cache lives in one execution, from reader admission through
// translation retirement. It cannot survive a PTE edit or context switch.
#[derive(Default)]
struct Output {
    page: u64,
    alias: u64,
    wall_calls: u64,
}

impl Output {
    fn address(&mut self, grant: Permit, va: u64, n: u64) -> Option<*mut u8> {
        let offset = va % PAGE;
        if va == 0 || offset > PAGE - n {
            return None;
        }
        let page = va - offset;
        if page != self.page || self.alias == 0 {
            // An editor can be waiting for this reader. Never wait for
            // the VM lock while the reader bit is set.
            #[cfg(debug_assertions)]
            let _lookup = audit::lookup(grant).unwrap_or_else(|error| fail(error));
            self.alias = HOST.get()?.vm.try_lock()?.local_output(grant.root, page)?;
            self.page = page;
        }
        Some((self.alias + offset) as *mut u8)
    }

    fn cpu(&mut self, grant: Permit, cpu: u64, node: u64) -> Option<u64> {
        let pointer = |va: u64, cache: &mut Self| {
            if va == 0 {
                Some(core::ptr::null_mut())
            } else {
                cache.address(grant, va, 4)
            }
        };
        let cpu = pointer(cpu, self)?;
        let node = pointer(node, self)?;
        for (ptr, value) in [(cpu, grant.cpu as u32), (node, 0)] {
            if !ptr.is_null() {
                // SAFETY: Both 4-byte outputs were checked before any store.
                // The active reader pins both pages, even when they overlap.
                unsafe { crate::usercopy::fragment(value.to_le_bytes().as_ptr(), ptr, 4) }
            }
        }
        Some(0)
    }
}

impl Local {
    fn complete(
        &self,
        frame: &mut Frame,
        grant: Permit,
        output: &mut Output,
        immediate: &mut u64,
    ) -> Option<u64> {
        let regs = &frame.regs;
        let nr = regs[self.number];
        let (first, second) = (regs[self.first], regs[self.second]);
        if nr == self.tid_op {
            Some(grant.tid)
        } else if nr == self.pid_op {
            Some(self.pid)
        } else if nr == self.parent_op {
            Some(self.parent)
        } else if nr == self.cpu_op {
            output.cpu(grant, first, second)
        } else if self.empty_op != 0 && nr == self.empty_op >> 32
            && second == self.empty_op & 0xffff_ffff && first != 0 && first & 3 == 0
        {
            let stats = &LANES[grant.cpu].stats;
            if INTEREST.empty(first) {
                stats.empty.fetch_add(1, Relaxed);
                Some(0)
            } else {
                stats.possible.fetch_add(1, Relaxed);
                None
            }
        } else if nr == self.time_op && first < 64 {
            let bit = 1u64 << first;
            let monotonic = self.clocks & bit != 0;
            let wall = self.wall_clocks & bit != 0;
            if monotonic == wall {
                return None; // unknown or ambiguous clock
            }
            let destination = output.address(grant, second, 16)?;
            let now = if wall {
                let ns = crate::sources::wall_ns();
                if ns == 0 {
                    return None;
                }
                output.wall_calls += 1;
                ns
            } else {
                HOST.get()?.nanos()
            };
            let words = [now / 1_000_000_000, now % 1_000_000_000];
            // SAFETY: The checked LP64 result fits the pinned private page.
            unsafe { crate::usercopy::fragment(words.as_ptr().cast(), destination, 16) }
            Some(0)
        } else {
            if self.values[0] != 0 {
                for word in self.values {
                    if nr == word >> 32 {
                        *immediate += 1;
                        return Some(word & 0xffff_ffff);
                    }
                }
            }
            None
        }
    }
}

fn acquire(lane: &Lane, grant: Permit) -> bool {
    loop {
        if CLOSING.load(Acquire) || LIVE[grant.slot].load(Acquire) != grant.decision {
            return false;
        }
        if !blocked(grant.root, SEALED.load(Acquire)) {
            lane.reading.store(grant.root, SeqCst);
            if !blocked(grant.root, SEALED.load(SeqCst))
                && LIVE[grant.slot].load(Acquire) == grant.decision
            {
                return true;
            }
            lane.reading.store(0, SeqCst);
        }
        core::hint::spin_loop();
    }
}

pub(super) fn execute(
    cursor: &mut Cursor,
    previous: &mut u64,
    cpu: usize,
    d: &Domain,
    lane: &Lane,
    mut job: Run,
) -> Check<Return> {
    #[cfg(debug_assertions)]
    let _reader = audit::reader(cpu, &job, d)?;
    let grant = job.grant;
    cursor.admit(cpu, grant)?;
    if !acquire(lane, grant) {
        return Ok(Return::Cancelled);
    }
    let epoch = LOCAL_EPOCH.load(Acquire);
    if lane.mapping_epoch.load(Relaxed) != epoch {
        machine::activate(d.root, d.low);
        lane.mapping_epoch.store(epoch, Relaxed);
    }
    let mut output = Output::default();
    let mut longest = Span::EMPTY;
    let mut running = 0;
    let mut last_end = 0;
    let mut entries = 0;
    let mut calls = 0;
    let mut immediate = 0;
    let begin = machine::ticks();
    let mut kernel_start = begin;
    let mut longest_local = 0;
    let mut interrupted = false;
    let mut trap = Trap::Timer;
    lane.stats.dispatch.fetch_add(1, Relaxed);
    let due = grant.deadline.min(begin.saturating_add(job.budget));
    // Publish before checking the redirect. A simultaneous affinity
    // change must either see this worker or be observed before entry.
    cycle::observe(grant, due);
    lane.executing.store(grant.decision, SeqCst);
    let admitted = cycle::enabled(cpu);
    if admitted && begin < due && RESELECT[grant.slot].load(SeqCst) != grant.decision {
        machine::arm_timer(due)?;
        #[cfg(target_arch = "aarch64")]
        // SAFETY: Executable lines were cleaned to PoU by the authoring
        // CPU. This CPU can have an older instruction cache for the VA.
        unsafe {
            core::arch::asm!("dsb ish", "ic iallu", "dsb ish", "isb", options(nostack))
        }
        #[cfg(target_arch = "riscv64")]
        machine::publish_code(0, 0);
        #[cfg(any(target_arch = "riscv64", target_arch = "loongarch64"))]
        machine::publish_user(grant.root);
        if *previous != grant.tid {
            *previous = grant.tid;
            lane.stats.switches.fetch_add(1, Relaxed);
        }
        let before = smp::kick_counts(cpu).1;
        loop {
            let start = machine::ticks();
            longest_local = longest_local.max(start.wrapping_sub(kernel_start));
            // SAFETY: The cursor consumed a unique grant, this worker
            // owns the CPU and frame. Readers pin all live mappings.
            trap = unsafe { tasks::run_on(cpu, &mut job.frame, grant.root) };
            let end = machine::ticks();
            crate::resident::io_trace::user(cpu, grant.tid, start, end);
            last_end = end;
            kernel_start = end;
            let duration = end.wrapping_sub(start);
            if duration > longest.end - longest.start {
                longest = Span::new(grant, start, end);
            }
            running += duration;
            entries += 1;
            if matches!(trap, Trap::Timer) {
                interrupted = smp::kick_counts(cpu).1 != before;
                if !interrupted {
                    lane.stats.timers.fetch_add(1, Relaxed);
                }
            }
            if !matches!(trap, Trap::Syscall)
                || blocked(grant.root, SEALED.load(Acquire))
                || !cycle::enabled(cpu)
                || RESELECT[grant.slot].load(Acquire) == grant.decision
                || end >= due
                || !job.local.as_ref().is_some_and(|op| {
                    if op.version != LOCAL_EPOCH.load(Acquire) {
                        return false;
                    }
                    if let Some(value) =
                        op.complete(&mut job.frame, grant, &mut output, &mut immediate)
                    {
                        job.frame.regs[op.result] = value;
                        true
                    } else {
                        false
                    }
                })
            {
                break;
            }
            calls += 1;
        }
        #[cfg(any(target_arch = "riscv64", target_arch = "loongarch64"))]
        machine::retire_user(d.root, d.low);
        machine::stop_timer()?;
        #[cfg(target_arch = "x86_64")]
        machine::retire_boot_irq()?;
        if machine::root() != d.root {
            fail("resident service root not restored")
        }
    }
    cycle::returned(grant, last_end, due, admitted);
    lane.executing.store(0, Release);
    lane.reading.store(0, SeqCst);
    let retired = machine::ticks();
    let system = retired.wrapping_sub(begin).saturating_sub(running);
    longest_local = longest_local.max(retired.wrapping_sub(kernel_start));
    lane.stats.longest_local.fetch_max(longest_local, Relaxed);
    lane.stats.entries.fetch_add(entries, Relaxed);
    lane.stats.calls.fetch_add(calls, Relaxed);
    if output.wall_calls != 0 {
        lane.stats.wall_calls.fetch_add(output.wall_calls, Relaxed);
    }
    if immediate != 0 {
        lane.stats.values.fetch_add(immediate, Relaxed);
    }
    lane.stats.user.fetch_add(running, Relaxed);
    lane.stats.system.fetch_add(system, Relaxed);
    Ok(Return::Thread(Receipt {
        job,
        trap,
        span: longest,
        user: running,
        system,
        interrupted,
    }))
}
