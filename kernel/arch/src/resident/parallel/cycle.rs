//! Optional, one-shot logical CPU evacuation. Policy is the sole publisher
//! of admission and topology. Hardware state is only written by the target.
//! The static set of SPSC queue owners survives until global retirement.
use super::*;
use crate::smp::ipi::Control;
static CONTROL: Once<Control> = Once::new();
pub(super) fn shutdown() -> Check {
    CONTROL.get().map_or(Ok(()), Control::close)
}
fn control() -> &'static Control {
    CONTROL.get().expect("missing CPU control endpoint")
}
const DRAIN: usize = 4;
static SAMPLE: AtomicU64 = AtomicU64::new(0);
static SINCE: AtomicU64 = AtomicU64::new(0);
static PRESSURE: AtomicBool = AtomicBool::new(false);
static WITHDRAWN: AtomicUsize = AtomicUsize::new(0);
static RETURNED: AtomicUsize = AtomicUsize::new(0);
static INTERRUPTED: AtomicUsize = AtomicUsize::new(0);
static ZERO: AtomicUsize = AtomicUsize::new(0);
const OPEN: usize = 0;
const STOP: usize = 1;
const START: usize = 2;
const DONE: usize = 3;
static TARGET: AtomicUsize = AtomicUsize::new(MAX_CPUS);
static COMMAND: AtomicUsize = AtomicUsize::new(OPEN);
static ACK: AtomicUsize = AtomicUsize::new(OPEN);
static SENDERS: AtomicUsize = AtomicUsize::new(0);
static WARMUP: AtomicUsize = AtomicUsize::new(0);
static TURNS: AtomicUsize = AtomicUsize::new(0);
static BEFORE: AtomicU64 = AtomicU64::new(0);
static INTERVAL: AtomicU64 = AtomicU64::new(0);
static LENGTH: AtomicUsize = AtomicUsize::new(128);

pub(super) fn configure(d: &Domain) -> Check {
    let mut id = None;
    let mut length = None;
    for arg in options().text.split_ascii_whitespace() {
        if arg == "glenda.cpu.cycle_pressure=1" && PRESSURE.swap(true, Relaxed) {
            return Err("duplicate CPU cycle pressure");
        }
        if let Some(n) = arg.strip_prefix("glenda.cpu.cycle=") {
            let i = n.parse::<usize>().map_err(|_| "invalid CPU cycle")?;
            if id.replace(i).is_some() || !d.cpus().contains(&i) {
                return Err("unknown or repeated CPU cycle");
            }
        }
        if let Some(n) = arg.strip_prefix("glenda.cpu.cycle_turns=") {
            let v = n
                .parse::<usize>()
                .map_err(|_| "invalid CPU cycle duration")?;
            if v == 0 || v > 1_000_000 || length.replace(v).is_some() {
                return Err("invalid CPU cycle duration");
            }
        }
    }
    if let Some(i) = id {
        if d.count < 2 {
            detail(format_args!("GLENDA:CYCLE_BUSY cpu={i} reason=last"));
            return Ok(());
        }
        LENGTH.store(length.unwrap_or(128), Release);
        CONTROL.call_once(|| Control::new(i));
        TARGET.store(i, Release);
    } else if length.is_some() || PRESSURE.load(Relaxed) {
        return Err("CPU cycle duration without target");
    }
    Ok(())
}
pub(super) fn enabled(i: usize) -> bool {
    TARGET.load(Relaxed) != i || !matches!(COMMAND.load(Acquire), DRAIN | STOP | START)
}

// Handoff runs outside POLICY. Join senders already committed to an IPI
// before the target deactivates the old endpoint.
pub(super) fn kick(i: usize) -> Check {
    if TARGET.load(Relaxed) != i {
        return smp::kick(i);
    }
    SENDERS.fetch_add(1, SeqCst);
    let result = if matches!(COMMAND.load(SeqCst), STOP | START) {
        Ok(())
    } else {
        smp::kick(i)
    };
    SENDERS.fetch_sub(1, SeqCst);
    result
}
fn empty(i: usize) -> bool {
    let l = &LANES[i];
    l.ready.load(Acquire) == 0
        && l.pending.load(Acquire) == 0
        && l.occupied.load(Acquire) == 0
        && l.reading.load(SeqCst) == 0
        && l.executing.load(SeqCst) == 0
        && !LIVE.iter().any(|v| {
            let g = v.load(Acquire);
            g != 0 && (g & 255) as usize == i
        })
}

// ENV snapshots every active affinity including blocked threads before
// syscall handling. A narrowing setaffinity may veto the same proposal.
pub(super) fn offer(page: &mut Record, remote: bool, origin: usize) {
    let i = TARGET.load(Relaxed);
    let ask = i < MAX_CPUS
        && COMMAND.load(Acquire) == OPEN
        && !remote
        && WARMUP.fetch_add(1, Relaxed) >= 64;
    page[480..484].copy_from_slice(&[
        if ask { i as u64 + 1 } else { 0 },
        0,
        u64::from(i < MAX_CPUS && !enabled(i)),
        u64::from(draining(origin)),
    ]);
}

pub(super) fn draining(i: usize) -> bool {
    TARGET.load(Relaxed) == i && COMMAND.load(Acquire) == DRAIN
}

// Called from the actual per-CPU trap path. A skipped execution still
// publishes a full receipt; cancellation alone never releases the slot.
pub(super) fn returned(g: Permit, entered: bool, interrupted: bool) {
    if draining(g.cpu) && RESELECT[g.slot].load(Acquire) == g.decision {
        if !entered {
            WITHDRAWN.fetch_add(1, Relaxed);
        }
        if interrupted {
            INTERRUPTED.fetch_add(1, Relaxed);
        }
    }
}

pub(super) fn conflict(remote: bool) {
    if remote && COMMAND.load(Acquire) == DRAIN {
        // Preserve any redirect decision already observed by a worker.
        // Old receipts remain owned and flow through the normal scheduler.
        COMMAND.store(DONE, Release);
        detail(format_args!(
            "GLENDA:CYCLE_BUSY cpu={} reason=remote",
            TARGET.load(Relaxed)
        ));
    }
}

// Keep SPSC ownership and LIVE intact. Redirect both a queued grant and
// the concurrently running frame. The SC handshake in execution::execute
// either observes the redirect before entry or exposes executing here.
fn seal(i: usize, d: &Domain) -> Check {
    let l = &LANES[i];
    if PRESSURE.load(Relaxed)
        && (d
            .cpus()
            .iter()
            .any(|&j| LANES[j].occupied.load(Acquire) < d.depth)
            || l.executing.load(SeqCst) == 0
            || l.ready.load(Acquire) == 0)
    {
        return Ok(());
    }
    // In the pressure diagnostic, sample a sustained execution across
    // separate policy turns. A trap that has already naturally returned
    // cannot demonstrate an IPI interrupting user code.
    if PRESSURE.load(Relaxed) {
        let current = l.executing.load(SeqCst);
        let now = machine::ticks();
        if current == 0 || SAMPLE.swap(current, Relaxed) != current {
            SINCE.store(now, Relaxed);
            return Ok(());
        }
        if now.saturating_sub(SINCE.load(Relaxed)) < d.hz / 4000 {
            return Ok(());
        }
    }
    COMMAND.store(DRAIN, SeqCst);
    let active = l.executing.load(SeqCst);
    let waiting = l.ready.load(Acquire);
    let mut count = 0;
    for (slot, live) in LIVE.iter().enumerate().skip(1) {
        let id = live.load(Acquire);
        if id != 0 && id as usize & 255 == i {
            RESELECT[slot].store(id, SeqCst);
            count += 1;
        }
    }
    if l.executing.load(SeqCst) != 0 || l.sleeping.load(SeqCst) {
        smp::kick(i)?;
    }
    detail(format_args!(
        "GLENDA:DRAIN_BEGIN cpu={i} issued={count} running={} queued={waiting}",
        usize::from(active != 0)
    ));
    Ok(())
}

pub(super) fn advance(page: &Record, host: &Host, d: &Domain) -> Check {
    let i = TARGET.load(Relaxed);
    if i >= MAX_CPUS {
        return Ok(());
    }
    if COMMAND.load(Acquire) == OPEN && page[480] == i as u64 + 1 {
        if page[481] != 1 {
            COMMAND.store(DONE, Release);
            detail(format_args!("GLENDA:CYCLE_BUSY cpu={i} reason=affinity"));
        } else if host.remote.lock().is_none() && LANES[i].stats.entries.load(Acquire) > 0 {
            seal(i, d)?;
        }
    }
    if page[483] != 0 {
        RETURNED.fetch_add(1, Relaxed);
        if page[320] == 0 {
            ZERO.fetch_add(1, Relaxed);
        }
    }
    match COMMAND.load(Acquire) {
        DRAIN if empty(i) => {
            detail(format_args!(
                "GLENDA:DRAIN_END cpu={i} returned={} skipped={} interrupted={} full={}",
                RETURNED.load(Relaxed),
                WITHDRAWN.load(Relaxed),
                INTERRUPTED.load(Relaxed),
                ZERO.load(Relaxed)
            ));
            let n = LANES[i].stats.entries.load(Acquire);
            BEFORE.store(n, Release);
            detail(format_args!(
                "GLENDA:CYCLE_CLOSE cpu={i} entries={n} remaining={}",
                d.count - 1
            ));
            SENDERS.fetch_add(1, SeqCst);
            COMMAND.store(STOP, SeqCst);
            let wake = if LANES[i].sleeping.load(SeqCst) {
                smp::kick(i)
            } else {
                Ok(())
            };
            SENDERS.fetch_sub(1, SeqCst);
            wake?;
        }
        STOP if ACK.load(Acquire) == STOP => {
            if !empty(i) {
                return Err("CPU acquired work while offline");
            }
            if TURNS.fetch_add(1, Relaxed) + 1 >= LENGTH.load(Relaxed) {
                COMMAND.store(START, Release);
                control().restart()?;
            }
        }
        START if ACK.load(Acquire) == START => {
            if !empty(i) || LANES[i].stats.entries.load(Acquire) != BEFORE.load(Acquire) {
                return Err("CPU admission during retirement");
            }
            control().release()?;
            COMMAND.store(DONE, Release);
            detail(format_args!(
                "GLENDA:CYCLE_OPEN cpu={i} turns={} timer_ticks={}",
                TURNS.load(Relaxed),
                INTERVAL.load(Acquire)
            ));
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn checkpoint(i: usize, d: &Domain) -> Check {
    if TARGET.load(Relaxed) != i || COMMAND.load(Acquire) != STOP {
        return Ok(());
    }
    while SENDERS.load(SeqCst) != 0 {
        core::hint::spin_loop()
    }
    if !empty(i) {
        return Err("CPU barrier with live permit");
    }
    machine::stop_timer()?;
    #[cfg(target_arch = "x86_64")]
    machine::retire_boot_irq()?;
    control().seal()?;
    machine::activate(d.root, d.low);
    if machine::root() != d.root {
        return Err("CPU retirement root");
    }
    control().wait(STOP, &ACK, &CLOSING)?;
    machine::activate(d.root, d.low);
    if machine::root() != d.root || !empty(i) {
        return Err("CPU restart state");
    }
    let begin = machine::ticks();
    let expiry = begin + d.hz / 500;
    machine::arm_timer(expiry)?;
    machine::wait_until_timer(expiry)?;
    machine::stop_timer()?;
    #[cfg(target_arch = "x86_64")]
    machine::retire_boot_irq()?;
    let end = machine::ticks();
    if end < expiry {
        return Err("CPU restart timer");
    }
    INTERVAL.store(end - begin, Release);
    smp::online(i)?;
    control().wait(START, &ACK, &CLOSING)?;
    Ok(())
}

pub(super) fn report() {
    let i = TARGET.load(Relaxed);
    if i == MAX_CPUS {
        return;
    }
    if ACK.load(Acquire) == START {
        let [sent, consumed, waits, cancelled] = control().counts();
        if sent != consumed || waits != consumed || waits + cancelled != 2 {
            fail("unbalanced CPU control")
        }
        detail(format_args!(
            "GLENDA:CONTROL_WAKE cpu={i} sent={sent} consumed={consumed} waits={waits} cancelled={cancelled}"
        ));
        detail(format_args!(
            "GLENDA:CYCLE_END cpu={i} entries={} turns={} closing={} timer_ticks={}",
            LANES[i].stats.entries.load(Relaxed),
            TURNS.load(Relaxed),
            u8::from(COMMAND.load(Acquire) != DONE),
            INTERVAL.load(Acquire)
        ));
    } else if COMMAND.load(Acquire) != DONE {
        detail(format_args!("GLENDA:CYCLE_BUSY cpu={i} reason=queue"));
    }
}
