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
const QUICK: usize = 1;
const COMPUTE: usize = 2;
const SHORT: usize = 3;
static MODE: AtomicUsize = AtomicUsize::new(0);
static DUE: AtomicU64 = AtomicU64::new(0);
static PHASE: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicU64 = AtomicU64::new(0);

pub(super) fn observe(g: Permit, due: u64) {
    if TARGET.load(Relaxed) == g.cpu && MODE.load(Relaxed) == COMPUTE {
        DUE.store(due, Relaxed);
    }
}

static SAMPLE: AtomicU64 = AtomicU64::new(0);
static SINCE: AtomicU64 = AtomicU64::new(0);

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
        if let Some(kind) = arg.strip_prefix("glenda.cpu.cycle_pressure=") {
            let mode = match kind {
                "1" => QUICK,
                "compute" => COMPUTE,
                "short" => SHORT,
                _ => return Err("invalid CPU cycle pressure"),
            };
            if MODE.swap(mode, Relaxed) != 0 {
                return Err("duplicate CPU cycle pressure");
            }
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
    } else if length.is_some() || MODE.load(Relaxed) != 0 {
        return Err("CPU cycle duration without target");
    }
    Ok(())
}
pub(super) fn enabled(i: usize) -> bool {
    // Pair the worker's executing.store with seal's COMMAND.store and
    // executing.load. Never wait for a per-slot redirect to close admission.
    TARGET.load(Relaxed) != i || !matches!(COMMAND.load(SeqCst), DRAIN | STOP | START)
}

// POLICY is the only writer. The configured target is a member of the
// immutable domain, including when the static offline mask is nonempty.
pub(super) fn withdrawn() -> Option<usize> {
    let id = TARGET.load(Relaxed);
    (id < MAX_CPUS && matches!(COMMAND.load(Acquire), DRAIN | STOP | START)).then_some(id)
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
    // A remote worker or configured CPU control transaction needs the
    // original bounded recheck, even before an evacuation starts.
    page[492] = u64::from(!remote && i == MAX_CPUS);
    let ask = i < MAX_CPUS
        && COMMAND.load(Acquire) == OPEN
        && !remote
        && WARMUP.fetch_add(1, Relaxed) >= 64;
    page[484..488].copy_from_slice(&[u64::from(ask && MODE.load(Relaxed) == COMPUTE), 0, 0, 0]);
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

// Only the current owner writes its slot. The SPSC receipt publishes all
// fields before collect() can read them. LIVE prevents intervening reuse.
static PROOF: [[AtomicU64; 5]; SLOTS] = [const { [const { AtomicU64::new(0) }; 5] }; SLOTS];
pub(super) fn returned(g: Permit, end: u64, due: u64, admitted: bool) {
    if TARGET.load(Relaxed) == g.cpu {
        let phase = COMMAND.load(SeqCst);
        if matches!(phase, OPEN | DRAIN) {
            for (out, v) in PROOF[g.slot]
                .iter()
                .zip([g.decision, end, due, phase as u64, u64::from(admitted)])
            {
                out.store(v, Relaxed);
            }
        }
    }
}
pub(super) fn collect(g: Permit, interrupted: bool, trap: &Trap, pc: u64) -> Check {
    if !draining(g.cpu) {
        return Ok(());
    }
    let [id, end, due, phase, admitted] = PROOF[g.slot].each_ref().map(|x| x.load(Relaxed));
    if id != g.decision || RESELECT[g.slot].load(Acquire) != id {
        return Err("stale CPU exit receipt");
    }
    let kind = match trap {
        Trap::Timer if end == 0 && !interrupted => {
            WITHDRAWN.fetch_add(1, Relaxed);
            "skipped"
        }
        Trap::Timer if interrupted => {
            INTERRUPTED.fetch_add(1, Relaxed);
            "ipi"
        }
        Trap::Timer => "timer",
        Trap::Syscall => "call",
        _ => "other",
    };
    if MODE.load(Relaxed) != 0 {
        detail(format_args!(
            "GLENDA:DRAIN_ADMISSION cpu={} grant={id} allowed={admitted}",
            g.cpu
        ));
        detail(format_args!(
            "GLENDA:DRAIN_FRAME cpu={} tid={} grant={} trap={kind} pc={pc:#x} due={due} end={end} sealed={}",
            g.cpu,
            g.tid,
            id,
            usize::from(phase == DRAIN as u64)
        ));
    }
    Ok(())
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
fn seal(i: usize, d: &Domain, page: &Record) -> Check {
    let l = &LANES[i];
    if MODE.load(Relaxed) != 0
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
    if MODE.load(Relaxed) == QUICK {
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
    // A trusted notification must identify an active peer with the same
    // uninterrupted decision at both observations. Neither its slot nor
    // its TID alone proves that it is running on this CPU.
    let mode = MODE.load(Relaxed);
    if mode == COMPUTE {
        let slot = page[485] as usize;
        let tid = page[486];
        let token = page[487];
        let id = l.executing.load(SeqCst);
        if id == 0
            || slot == 0
            || slot >= LIVE.len()
            || tid == 0
            || token == 0
            || LIVE[slot].load(Acquire) != id
            || CONTEXTS.lock()[slot].identity[0] != tid
        {
            return Ok(());
        }
        let now = machine::ticks();
        if SAMPLE.swap(id, Relaxed) != id {
            PHASE.store(token, Relaxed);
            STARTED.store(now, Relaxed);
            return Ok(());
        }
        if token <= PHASE.load(Relaxed)
            || now.saturating_add(d.hz / 500) >= DUE.load(Relaxed)
            || l.executing.load(SeqCst) != id
        {
            return Ok(());
        }
    }
    let seal_time = machine::ticks();
    COMMAND.store(DRAIN, SeqCst);
    let active = l.executing.load(SeqCst);
    let waiting = l.ready.load(Acquire);
    // POLICY holds collection until all live slots have been redirected.
    // Start interrupt delivery now, before the scan can delay a busy peer.
    let sent = active != 0 || l.sleeping.load(SeqCst);
    let request = machine::ticks();
    if sent {
        smp::kick(i)?;
    }
    let mut count = 0;
    for (slot, live) in LIVE.iter().enumerate().skip(1) {
        let id = live.load(Acquire);
        if id != 0 && id as usize & 255 == i {
            RESELECT[slot].store(id, SeqCst);
            count += 1;
        }
    }
    if mode != 0 {
        detail(format_args!(
            "GLENDA:DRAIN_REQUEST cpu={i} grant={active} tid={} first={} second={} begin={} seal={seal_time} request={request} sent={} hz={}",
            page[486],
            PHASE.load(Relaxed),
            page[487],
            STARTED.load(Relaxed),
            usize::from(sent),
            d.hz
        ));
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
            seal(i, d, page)?;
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
