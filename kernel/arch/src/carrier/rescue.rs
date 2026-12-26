//! Boot-only pause experiment. The policy uses a dedicated reservation.
//! Scans and ordinary work remain under the first subject.
use super::*;
use crate::{leaf::ReceiveJob, paging::PAGE};
use glenda_core::cspace::NO_RESOURCE;

static PAUSED: AtomicBool = AtomicBool::new(false);
pub(super) fn paused() -> bool {
    PAUSED.load(Ordering::Acquire)
}

// Each record belongs to an installed 040A, not a model run queue.
// Index zero is the ordinary mutator. The others may scan a stopped heap.
static READY: [Mutex<Option<Worker>>; 3] = [const { Mutex::new(None) }; 3];
static FACTS: Mutex<Option<Facts>> = Mutex::new(None);
static CHOICE: Mutex<Option<(u64, u64)>> = Mutex::new(None);
const NORMAL: u64 = 1;
const SCAN: u64 = 2;
const FREE: u64 = 3;
const ID: u64 = 65535;

/// Only the final, independently runnable ordinary successor qualifies.
/// A publication without a matching installed ready owner proves nothing.
pub(super) fn fallback(cpu: u64) -> bool {
    if paused() || !crate::preempt::first_online() {
        return false;
    }
    let Some((selection, _)) = *CHOICE.lock() else {
        return false;
    };
    READY[0].lock().as_ref().is_some_and(|w| {
        let ready = w.thread.instance();
        w.mode == Mode::Exit
            && w.host.r.cpu == cpu
            && ready.cpu == cpu
            && w.host.unpermitted(ready)
            && w.host.entry.is_some()
            && selection & ID == w.host.r.id.principal
            && (selection >> 32) & 255 == NORMAL
            && (selection >> 40) & 255 == cpu
            && selection >> 48 == 5
    })
}

struct Facts {
    round: u64,
    cursor: u64,
    task: [u64; 2],
    page: [u64; 2],
    blocked: u64,
    domain: u64,
}

type Pick = extern "C" fn(u64, u64, u64) -> u64;

// Only the admitted code page is mapped in this service. Every Go entry
// takes three scalar words. No lock, pointer or ordinary P is lent.
pub(super) fn serve() {
    let image = direct::image();
    require(image.segments.len() == 1 && image.segments[0].flags == 5);
    // SAFETY: ReceiveJob::policy authenticates the entire relocated page
    // and the fixed offset of this reviewed three-register function.
    let pick = unsafe { core::mem::transmute::<u64, Pick>(image.entry) };
    for round in 0..=4 {
        if round == 1 {
            entry::exhaust();
        }
        let facts = FACTS.lock().take().unwrap();
        require(facts.round == round && paused() == (1..=3).contains(&round));
        let choose = |class: u64, [a, b]: [u64; 2]| {
            let request = facts.domain | class << 32 | 1 << 16 | facts.cursor;
            let result = pick(request, a, b);
            require(result == pick(request, b, a));
            // Reject zero demand, stale CPU/pause epochs and insufficient
            // budgets. The probe cannot change the live publication.
            require(pick(request & !(ID << 16), a, b) == 0);
            require(pick(request ^ (1 << 48), a, b) == 0 && pick(request ^ (1 << 40), a, b) == 0);
            require(pick(request | (ID << 16), a, b) == 0);
            if round == 1 {
                let rotated = pick(request ^ ID, a, b);
                require(result != 0 && rotated != result && [a, b].contains(&rotated));
            }
            result
        };
        if paused() {
            let request = facts.domain | SCAN << 32 | 1 << 16 | facts.cursor;
            require(facts.blocked != 0 && pick(request, facts.blocked, 0) == 0);
        }
        let task = choose(if paused() { SCAN } else { NORMAL }, facts.task);
        let page = choose(FREE, facts.page);
        require(CHOICE.lock().replace((task, page)).is_none());
        if round < 4 {
            require(handoff::pause(round + 1) == 0);
        }
    }
}

fn offer(w: &mut Worker, domain: u64) -> u64 {
    let ready = w.thread.instance();
    let r = &w.host.r;
    let class = match w.mode {
        Mode::Scan => SCAN,
        Mode::Exit => NORMAL,
        _ => fail("policy candidate"),
    };
    require(
        w.host.unpermitted(ready)
            && ready.cpu == r.cpu
            && r.cpu == ((domain >> 40) & 255)
            && ready.generation == 1
            && ready.seq == 3
            && r.id.principal <= ID,
    );
    let id = r.id.principal;
    // Actual negative authorization check, not a cached boolean.
    require(w.thread.permit(ready, &mut w.host) == Err(DENIED));
    let millis = w.host.allowance_ns() / 1_000_000;
    require(millis > 0 && millis < ID);
    domain | class << 32 | millis << 16 | id
}

fn candidate(i: usize, domain: u64) -> u64 {
    READY[i].lock().as_mut().map_or(0, |w| offer(w, domain))
}

fn activate(
    choice: u64,
    domain: u64,
    job: &mut ReceiveJob<'_>,
    scheduled: &mut Option<Instance>,
) -> Result<(), i64> {
    require(choice != 0 && (choice >> 32) & 255 == if paused() { SCAN } else { NORMAL });
    // Recover by identity only. No iteration order, scoring or fallback.
    let mut found = None;
    for slot in &READY {
        let mut guard = slot.lock();
        if guard.as_mut().is_some_and(|w| offer(w, domain) == choice) {
            require(found.is_none());
            found = Some(slot);
        }
    }
    let selected = found.ok_or(STALE)?;
    require(scheduled.is_none());
    // The selection is still private. Once queued, launch_from consumes
    // exactly this permit and never restarts its wall deadline.
    machine::disable_preemption();
    let first = initial_window()?;
    // Only the boot CPU selects READY entries. Keep the worker in its
    // slot until admission succeeds, without holding a guard across IRQs.
    let w = {
        let mut slot = selected.lock();
        let w = slot.as_mut().ok_or(STALE)?;
        *scheduled = Some(authorize(w, Some(first))?);
        require(scheduled.as_ref() == Some(&w.thread.instance()));
        slot.take().unwrap()
    };
    require(THREAD.lock().replace(w).is_none());
    INSTALLED.store(true, Ordering::Release);
    require(launch_from(Some(job), Some(scheduled))?.is_none() && scheduled.is_none());
    Ok(())
}

// Three private pages in the granted, otherwise unallocated RAM suffix.
// Reserve them before the pause. One is the boot CPU's ordinary cache;
// the other two are disjoint single-page emergency extents.
struct Pages {
    base: u64,
    pin: u64,
    values: [u64; 3],
}
impl Pages {
    fn reserve(boot: &BootInfo<'_>, ram: (u64, u64, u64)) -> Result<Self, i64> {
        let offset = host::BINDINGS * (STACK_BYTES + PAGE + 2 * boot.window_bytes());
        let base = machine::DIRECT
            .checked_add(ram.1)
            .and_then(|v| v.checked_add(offset))
            .ok_or(NO_RESOURCE)?;
        if offset + 5 * PAGE > ram.2
            || !base.is_multiple_of(PAGE)
            || base
                .checked_add(5 * PAGE)
                .is_none_or(|end| end > boot.image_va())
        {
            return Err(NO_RESOURCE);
        }
        let pin = INITIAL.lock().admit(ram.0, 0x210)?;
        Ok(Self {
            base,
            pin,
            values: [0; 3],
        })
    }
    fn offer(&self, i: usize, domain: u64) -> u64 {
        if self.values[i] != 0 {
            return 0;
        }
        domain | FREE << 32 | 1 << 16 | (i as u64 + 1)
    }
    fn reserve_choice(&mut self, choice: u64, domain: u64) {
        let i = ((choice & ID) - 1) as usize;
        require(i < 3 && choice == self.offer(i, domain) && paused() == (i != 0));
        let value = machine::ticks() | 1;
        self.values[i] = value;
        let page = self.base + 2 * PAGE * i as u64;
        // SAFETY: The boot root alone owns this checked normal RAM page,
        // strictly beyond every carrier lease. No slice escapes the call.
        unsafe {
            core::ptr::write_bytes(page as *mut u8, 0, PAGE as usize);
            (page as *mut u64).write_volatile(value);
        }
        require(word(page, 0) == value && self.offer(i, domain) == 0);
    }
    fn release(self) -> Result<(), i64> {
        for (i, value) in self.values.into_iter().enumerate() {
            let page = self.base + 2 * PAGE * i as u64;
            require(value != 0 && word(page, 0) == value);
            // SAFETY: Same exclusive reservation, before releasing its pin.
            unsafe {
                core::ptr::write_bytes(page as *mut u8, 0, PAGE as usize);
            }
            require((0..PAGE).step_by(8).all(|off| word(page, off) == 0));
        }
        INITIAL.lock().complete(self.pin)
    }
}

pub(super) fn run(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
    job: &mut ReceiveJob<'_>,
) -> Result<(), i64> {
    let bytes = pool.bytes / 4;
    if !bytes.is_multiple_of(PAGE) {
        return Err(NO_RESOURCE);
    }
    let part = |i: u64| Memory {
        bytes,
        va: pool.va + i * bytes,
        pa: pool.pa + i * bytes,
        ..pool
    };
    let prepare = |i: usize, ordinal: u64, image| -> Result<(), i64> {
        let mode = if i == 0 { Mode::Exit } else { Mode::Scan };
        install(boot, part(i as u64), low, ram, mode, ordinal, image)?;
        INSTALLED.store(false, Ordering::Release);
        let w = THREAD.lock().take().unwrap();
        require(READY[i].lock().replace(w).is_none());
        Ok(())
    };
    prepare(0, 3, Some(job.image()))?;
    install(boot, part(3), low, ram, Mode::Policy, 9, Some(job.policy()))?;
    entry::install();
    let cpu = THREAD.lock().as_ref().unwrap().host.r.cpu;
    require(cpu <= 255);
    let mut pages = Pages::reserve(boot, ram)?;
    // A real core permit is deposited and consumed exactly once by
    // launch_from. No automatic refill exists at the pause boundary.
    let mut scheduled = None;
    for round in 0..=4 {
        if round == 1 {
            require(!PAUSED.swap(true, Ordering::AcqRel));
            require(
                scheduled.is_none()
                    && READY.iter().all(|s| s.lock().is_none())
                    && pages.values[0] != 0,
            );
            log(format_args!(
                "GLENDA:NATIVE_PAUSE ordinary=0 cache=0 frames=2 roots=1"
            ));
            // No prepublished candidate, page request or service permit
            // survives into the pause. Install fresh ready facts only now.
            prepare(0, 4, Some(job.image()))?;
            prepare(1, 10, None)?;
            prepare(2, 11, None)?;
        } else if round == 4 {
            job.scan_stopped();
            require(PAUSED.swap(false, Ordering::AcqRel));
        }
        let domain = (round + 1) << 48 | cpu << 40;
        let cursor = machine::ticks() & ID;
        let ordinary = candidate(0, domain);
        let mut task = if paused() {
            [candidate(1, domain), candidate(2, domain)]
        } else {
            [ordinary, 0]
        };
        // Include the actual ready mutator beside the remaining scan
        // and again after all scans finish. Go must reject its class.
        if paused()
            && let Some(empty) = task.iter_mut().find(|slot| **slot == 0)
        {
            *empty = ordinary;
        }
        let page = if paused() {
            [pages.offer(1, domain), pages.offer(2, domain)]
        } else {
            [pages.offer(0, domain), 0]
        };
        require(
            FACTS
                .lock()
                .replace(Facts {
                    round,
                    domain,
                    cursor,
                    task,
                    page,
                    blocked: ordinary,
                })
                .is_none(),
        );
        let next = if round == 0 {
            launch(None)?
        } else {
            handoff::resume_chain(0)?
        };
        require(next == if round == 4 { None } else { Some(round + 1) });
        let (who, which) = CHOICE.lock().take().unwrap();
        let allowed = if paused() { SCAN } else { NORMAL };
        require(
            task.contains(&who)
                && page.contains(&which)
                && (who != 0) == task.iter().any(|v| (v >> 32) & 255 == allowed)
                && (which != 0) == page.iter().any(|&v| v != 0),
        );
        log(format_args!(
            "GLENDA:NATIVE_PICK round={round} cursor={cursor} tasks={},{} pages={},{} task={} page={}",
            task[0] & ID,
            task[1] & ID,
            page[0] & ID,
            page[1] & ID,
            who & ID,
            which & ID
        ));
        if which != 0 {
            pages.reserve_choice(which, domain);
        }
        if who != 0 {
            activate(who, domain, job, &mut scheduled)?;
            if !paused() {
                job.retired(round == 4);
            }
        }
    }
    require(READY.iter().all(|s| s.lock().is_none()) && !paused());
    pages.release()?;
    log(format_args!(
        "GLENDA:NATIVE_RESCUE scans=2 pages=3 exhausted=2 ordinary=denied stale=denied scrubbed=3"
    ));
    Ok(())
}
