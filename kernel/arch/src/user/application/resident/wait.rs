//! Scheduler-side registrations for serialized native calls. The Unix process
//! and file services own signal, child and descriptor state, including the
//! consume step. A wait record contains no borrowed stack pointer.
use super::super::{copy_user, now};
use super::{BANK, Bank, LIMIT, Record, machine};
use core::ptr;
use spin::Mutex;

mod order;
mod select;
type Result<T> = core::result::Result<T, i64>;
#[derive(Clone, Copy, Default)]
enum Pending {
    #[default]
    Idle,
    Word {
        addr: u64,
        until: u64,
    },
    Epoll {
        fd: u64,
        until: u64,
        out: u64,
        count: u64,
    },
    Child {
        id: u64,
        options: u64,
        status: u64,
    },
    Select(select::Selection),
    Console {
        out: u64,
    },
    Poll {
        out: u64,
        n: u64,
        until: u64,
        masked: bool,
    },
    Sleep {
        until: u64,
        remain: u64,
        wall: bool,
    },
    Signal,
    Ready(i64),
}
#[derive(Clone, Copy, Default)]
struct State {
    task: u64,
    parent: u64,
    wait: Pending,
    returning: bool,
    interrupted: bool,
}
struct WaitTable {
    rows: [State; 65],
    words: order::Order,
}
static THREADS: Mutex<WaitTable> = Mutex::new(WaitTable {
    words: order::Order::new(),
    rows: [State {
        task: 0,
        parent: 0,
        wait: Pending::Idle,
        returning: false,
        interrupted: false,
    }; 65],
});

impl Bank {
    fn field(&self, n: usize) -> u64 {
        // SAFETY: Indices are constants within the private execution record,
        // accessed only by the sole dispatcher while execution is stopped.
        unsafe { (*(self.records as *const Record))[n] }
    }
    fn put_field(&self, n: usize, value: u64) {
        // SAFETY: Same exclusive scheduler scope as field.
        unsafe {
            (*(self.records as *mut Record))[n] = value;
        }
    }
    fn select(&self, tid: u64, s: State) {
        self.put_field(21, s.task);
        self.put_field(22, s.task);
        self.put_field(23, s.parent);
        self.put_field(34, tid);
    }
    fn process(&self, op: u64, args: [u64; 4]) -> Result<i64> {
        let r = self.forward(0, 8, op, args) as i64;
        if r < 0 { Err(r) } else { Ok(r) }
    }
    fn words(&self) -> [u64; 4] {
        [self.field(8), self.field(9), self.field(10), self.field(11)]
    }
    fn read<const N: usize>(&self, user: u64) -> Result<[u8; N]> {
        let mut data = [0; N];
        if !copy_user(
            self.field(21),
            false,
            user,
            data.as_mut_ptr() as u64,
            N as u64,
        ) {
            return Err(-14);
        }
        Ok(data)
    }
    fn write(&self, user: u64, bytes: &[u8]) -> Result<()> {
        if !copy_user(
            self.field(21),
            true,
            user,
            bytes.as_ptr() as u64,
            bytes.len() as u64,
        ) {
            return Err(-14);
        }
        Ok(())
    }
    fn park(&self, wait: Pending) -> Result<i64> {
        let mut states = THREADS.lock();
        let s = &mut states.rows[self.field(34) as usize];
        if matches!(wait, Pending::Word { .. }) && core::mem::take(&mut s.interrupted) {
            return Err(-4);
        }
        s.wait = wait;
        if matches!(wait, Pending::Word { .. }) {
            states.words.append(self.field(34) as usize);
        }
        Err(-11)
    }
    fn wait_child(&self, id: u64, options: u64, status: u64) -> Result<i64> {
        let pid = self.process(5, [id, options, 0, 0])?;
        if pid > 0 {
            if status != 0 {
                self.write(status, &(self.field(9) as u32).to_le_bytes())?;
            }
            self.process(5, [id, options, 1, 0])?;
        }
        Ok(pid)
    }
    fn console(&self, out: u64) -> Result<i64> {
        let mut ch = INPUT
            .lock()
            .take()
            .map_or_else(crate::resident::uart_get, Ok)? as u8;
        if ch == 4 {
            return Ok(0);
        }
        if ch == 13 {
            ch = 10;
        }
        self.write(out, &[ch])?;
        machine::put(ch);
        Ok(1)
    }
    fn events(&self, fd: u64, out: u64, count: u64) -> Result<i64> {
        if count == 0 || count > LIMIT / 16 {
            return Err(-22);
        }
        let n = self.forward(0, 9, 37, [fd, count, 0, 0]) as i64;
        if n <= 0 {
            return Ok(n);
        }
        let n = n as u64;
        if n > count {
            return Err(-5);
        }
        let step = if machine::MACHINE == 62 { 12 } else { 16 };
        if step == 12 {
            // SAFETY: Shrink the exclusive peer loan in place. Each record
            // consists of a 32-bit mask and 64-bit token at native offset 8.
            unsafe {
                let base = self.loan as *mut u8;
                for i in 0..n as usize {
                    ptr::copy(base.add(i * 16), base.add(i * 12), 4);
                    ptr::copy(base.add(i * 16 + 8), base.add(i * 12 + 4), 8);
                }
            }
        }
        if !copy_user(self.field(21), true, out, self.loan, n * step) {
            return Err(-14);
        }
        Ok(n as i64)
    }
}
fn valid(t: u64) -> bool {
    (1..=64).contains(&t)
}

pub(in super::super) fn bind(
    task: u64,
    tid: u64,
    parent: u64,
) -> core::result::Result<(), &'static str> {
    let Some(bank) = BANK.get() else {
        return Ok(());
    };
    if !valid(task) || !valid(tid) {
        return Err("native Unix identity");
    }
    let mut states = THREADS.lock();
    let s = &mut states.rows[tid as usize];
    if s.task != task && !(s.task == 0 && task == 1 && tid == 1) {
        return Err("unregistered Unix thread");
    }
    s.task = task;
    s.parent = parent;
    bank.select(tid, *s);
    Ok(())
}
fn register(child: u64, tid: u64, process: bool) -> Result<()> {
    let bank = BANK.get().ok_or(-38)?;
    let current = bank.field(21);
    if !valid(tid) || !valid(child) || process == (child == current) {
        return Err(-22);
    }
    let mut states = THREADS.lock();
    if states.rows[tid as usize].task != 0 {
        return Err(-11);
    }
    if process {
        let rc = bank.forward(0, 9, 14, [child, 0, 0, 0]) as i64;
        if rc < 0 {
            return Err(rc);
        }
    }
    if let Err(e) = bank.process(81, [child, tid, 0, 0]) {
        if process {
            bank.put_field(21, child);
            bank.forward(0, 9, 16, [0; 4]);
            bank.put_field(21, current);
        }
        return Err(e);
    }
    states.words.remove(tid as usize);
    states.rows[tid as usize] = State {
        task: child,
        parent: if process { current } else { bank.field(23) },
        ..State::default()
    };
    Ok(())
}
pub(in super::super) fn thread(tid: u64) -> Result<()> {
    register(BANK.get().ok_or(-38)?.field(21), tid, false)
}
pub(in super::super) fn fork(child: u64, child_tid: u64) -> Result<()> {
    register(child, child_tid, true)
}
pub(in super::super) fn retire(tid: u64) {
    if !valid(tid) {
        return;
    }
    let mut states = THREADS.lock();
    states.words.remove(tid as usize);
    let state = core::mem::take(&mut states.rows[tid as usize]);
    if let Some(bank) = BANK.get()
        && state.task != 0
    {
        bank.select(tid, state);
        let _ = bank.process(82, [0; 4]);
        bank.forward(0, 21, 88, [0; 4]);
    }
}
pub(in super::super) fn exit(task: u64, status: i32, stamp: impl Fn() -> u64) -> [u64; 3] {
    let Some(bank) = BANK.get() else { return [0; 3] };
    if !valid(task) {
        return [0; 3];
    }
    let start = stamp();
    for tid in 1..=64 {
        if THREADS.lock().rows[tid as usize].task == task {
            retire(tid);
        }
    }
    let retired = stamp();
    bank.put_field(21, task);
    bank.put_field(22, task);
    bank.forward(0, 9, 16, [0; 4]);
    let closed = stamp();
    let _ = bank.process(4, [status as u32 as u64, 0, 0, 0]);
    [
        retired.saturating_sub(start),
        closed.saturating_sub(retired),
        stamp().saturating_sub(closed),
    ]
}
// An untimed word wait can only leave the queue through an explicit
// wake, cancellation or retirement. Other service waits may also need
// a deadline check or a device/signal scan.
pub(in super::super) fn alarm_ns(tid: u64) -> u64 {
    match THREADS.lock().rows[tid as usize].wait {
        Pending::Word { until, .. } => until,
        _ => 0,
    }
}
pub(in super::super) fn blocked(tid: u64) -> bool {
    valid(tid) && !matches!(THREADS.lock().rows[tid as usize].wait, Pending::Idle)
}
pub(in super::super) fn returning(tid: u64) -> bool {
    valid(tid) && core::mem::take(&mut THREADS.lock().rows[tid as usize].returning)
}
pub(in super::super) fn delivery(tid: u64, logical: u64) -> Option<[u64; 4]> {
    let bank = BANK.get()?;
    if !valid(tid) {
        return None;
    }
    let s = THREADS.lock().rows[tid as usize];
    if s.task == 0 || s.returning || !matches!(s.wait, Pending::Idle) {
        return None;
    }
    bank.select(tid, s);
    let revision = super::super::threads::delivery_revision();
    match bank.process(87, [0; 4]) {
        Ok(1) => Some(bank.words()),
        Ok(0) => {
            super::super::threads::empty_delivery(tid, logical, revision);
            None
        }
        _ => None,
    }
}

pub(in super::super) fn poll(tid: u64) -> Option<i64> {
    let bank = BANK.get()?;
    if !valid(tid) {
        return None;
    }
    let s = THREADS.lock().rows[tid as usize];
    if matches!(s.wait, Pending::Idle) {
        return None;
    }
    bank.select(tid, s);
    let result = match s.wait {
        Pending::Sleep {
            until,
            remain,
            wall,
        } => {
            let at = if wall {
                crate::sources::wall_ns()
            } else {
                now()
            };
            if at >= until {
                Some(0)
            } else if s.interrupted || bank.process(87, [0; 4]).ok() == Some(1) {
                THREADS.lock().rows[tid as usize].interrupted = false;
                let left = until - at;
                let mut bytes = [0u8; 16];
                bytes[..8].copy_from_slice(&(left / 1_000_000_000).to_le_bytes());
                bytes[8..].copy_from_slice(&(left % 1_000_000_000).to_le_bytes());
                if remain != 0 && bank.write(remain, &bytes).is_err() {
                    Some(-14)
                } else {
                    Some(-4)
                }
            } else {
                return None;
            }
        }
        Pending::Ready(r) => Some(r),
        Pending::Poll {
            out,
            n,
            until,
            masked,
        } => {
            let rc = bank.scan_poll(out, n, until).unwrap_or_else(|e| e);
            if rc != -11 {
                if masked {
                    let _ = bank.process(92, [0; 4]);
                }
                Some(rc)
            } else {
                None
            }
        }
        Pending::Select(sel) => {
            let rc = sel.scan(bank).unwrap_or_else(|e| e);
            if rc == -11 {
                None
            } else {
                if sel.masked {
                    let _ = bank.process(92, [0; 4]);
                }
                Some(rc)
            }
        }
        Pending::Console { out } => match bank.console(out) {
            Err(-11) => None,
            Ok(n) | Err(n) => Some(n),
        },
        Pending::Word { until, .. } => (now() >= until).then_some(-110),
        Pending::Epoll {
            fd,
            until,
            out,
            count,
        } => {
            let rc = bank.events(fd, out, count).unwrap_or_else(|e| e);
            (rc != 0 || now() >= until).then_some(rc)
        }
        Pending::Child {
            id,
            options,
            status,
        } => match bank.wait_child(id, options, status) {
            Err(-11) => None,
            Ok(n) | Err(n) => Some(n),
        },
        _ => None,
    }
    .or_else(|| (bank.process(87, [0; 4]).ok() == Some(1)).then_some(-4))?;
    if let Pending::Select(sel) = s.wait
        && (result >= 0 || result == -4)
    {
        sel.remaining(bank);
    }
    let mut states = THREADS.lock();
    if matches!(s.wait, Pending::Word { .. }) {
        states.words.remove(tid as usize);
    }
    states.rows[tid as usize].wait = Pending::Idle;
    Some(result)
}

struct Args([u8; 48]);
impl Args {
    fn int(&self, i: usize) -> u64 {
        u32::from_le_bytes(self.0[i..i + 4].try_into().unwrap()).into()
    }
    fn word(&self, i: usize) -> u64 {
        u64::from_le_bytes(self.0[i..i + 8].try_into().unwrap())
    }
}

fn wait_word(bank: &Bank, addr: u64) -> Result<u64> {
    let task = bank.field(21);
    if !valid(task) || addr & 3 != 0 {
        return Err(-14);
    }
    let t = super::super::process::task(task);
    let mem = &t.as_ref().ok_or(-14)?.address;
    if !mem.permits(addr, 4, 1) {
        return Err(-14);
    }
    // SAFETY: An aligned user word cannot straddle pages. The Native
    // service gate and task guard pin the translation for this load.
    Ok(unsafe { super::super::access::word(mem.alias(addr)) } as u64)
}
fn word_wait(bank: &Bank, r: &Args) -> Result<i64> {
    let addr = r.word(0);
    let op = r.int(8) & !128;
    let value = r.int(12);
    let extra = r.word(16);
    let target = r.word(24);
    if addr & 3 != 0 {
        return Err(-22);
    }
    let current = wait_word(bank, addr)?;
    match op {
        0 => {
            if current != value {
                return Err(-11);
            }
            let mut until = u64::MAX;
            if extra != 0 {
                let ts = bank.read::<16>(extra)?;
                let sec = i64::from_le_bytes(ts[..8].try_into().unwrap());
                let nano = i64::from_le_bytes(ts[8..].try_into().unwrap());
                if sec < 0 || !(0..1_000_000_000).contains(&nano) {
                    return Err(-22);
                }
                if sec == 0 && nano == 0 {
                    return Err(-110);
                }
                until = now()
                    .saturating_add((sec as u64).saturating_mul(1_000_000_000))
                    .saturating_add(nano as u64);
            }
            bank.park(Pending::Word { addr, until })
        }
        1 | 3 | 4 => {
            let move_count = if op == 1 {
                0
            } else {
                if target & 3 != 0 || target == addr {
                    return Err(-22);
                }
                wait_word(bank, target)?;
                if op == 4 && current != r.int(32) {
                    return Err(-11);
                }
                extra as u32 as u64
            };
            let mut count = 0;
            let task = bank.field(21);
            let mut states = THREADS.lock();
            // Take a bounded order snapshot. Requeued entries join the
            // destination tail and cannot be visited again by this wake.
            let order = states.words;
            let at = now();
            for &raw in order.entries() {
                if count == value + move_count {
                    break;
                }
                let slot = usize::from(raw);
                let state = states.rows[slot];
                if state.task != task {
                    continue;
                }
                let Pending::Word { addr: key, until } = state.wait else {
                    continue;
                };
                if key != addr {
                    continue;
                }
                if at >= until || count < value {
                    states.words.remove(slot);
                    states.rows[slot].wait = Pending::Ready(if at >= until { -110 } else { 0 });
                    super::super::threads::ready(u64::from(raw));
                    if at >= until {
                        continue;
                    }
                } else {
                    states.rows[slot].wait = Pending::Word {
                        addr: target,
                        until,
                    };
                    states.words.append(slot);
                }
                count += 1;
            }
            Ok(count as i64)
        }
        _ => Err(-38),
    }
}

fn signal(bank: &Bank, op: u64, r: &Args) -> Result<i64> {
    match op {
        31 if r.word(16) == 0 && r.int(24) == 0 => {
            let target = if r.int(12) == 2 {
                super::super::threads::resolve(r.int(4)).ok_or(-3)?
            } else {
                r.int(4)
            };
            bank.process(85, [r.int(0), target, r.int(8), r.int(12)])
        }
        32 if r.word(20) == 8 => {
            let (sig, src, dst) = (r.int(0), r.word(4), r.word(12));
            let restorer = matches!(machine::MACHINE, 62 | 183);
            if src != 0 {
                let bytes = bank.read::<32>(src)?;
                for i in 0..4 {
                    bank.put_field(
                        8 + i,
                        u64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().unwrap()),
                    );
                }
                if !restorer {
                    bank.put_field(11, bank.field(10));
                    bank.put_field(10, 0);
                }
            }
            bank.process(83, [sig, u64::from(src != 0), 0, 0])?;
            if dst != 0 {
                let mut old = bank.words();
                if !restorer {
                    old.swap(2, 3);
                }
                let mut out = [0; 32];
                for (i, v) in old.iter().enumerate() {
                    out[8 * i..8 * i + 8].copy_from_slice(&v.to_le_bytes());
                }
                bank.write(dst, &out)?;
            }
            Ok(0)
        }
        33 if r.word(20) == 8 => {
            let (how, src, dst) = (r.int(0), r.word(4), r.word(12));
            let mask = if src != 0 {
                u64::from_le_bytes(bank.read(src)?)
            } else {
                0
            };
            bank.process(84, [how, u64::from(src != 0), mask, 0])?;
            if dst != 0 {
                bank.write(dst, &bank.field(8).to_le_bytes())?;
            }
            Ok(0)
        }
        34 if r.word(8) == 8 => {
            bank.process(90, [0; 4])?;
            bank.write(r.word(0), &bank.field(8).to_le_bytes())?;
            Ok(0)
        }
        36 if r.word(8) == 8 => {
            let set = u64::from_le_bytes(bank.read(r.word(0))?);
            bank.process(86, [set, 0, 0, 0])?;
            bank.park(Pending::Signal)
        }
        35 => Err(-38),
        _ => Err(-22),
    }
}
pub(super) fn request(bank: &Bank, op: u64, a: u64, b: u64, c: u64, d: u64) -> Result<i64> {
    match op {
        30 if b > 0 => {
            return match bank.console(a) {
                Err(-11) => bank.park(Pending::Console { out: a }),
                other => other,
            };
        }
        23 if a == u64::MAX && d < 4 => {
            let relative = d & 1 == 0;
            let wall = d == 1;
            let at = if wall {
                crate::sources::wall_ns()
            } else {
                now()
            };
            let until = if relative { at.saturating_add(b) } else { b };
            if until <= at {
                return Ok(0);
            }
            return bank.park(Pending::Sleep {
                until,
                remain: if relative { c } else { 0 },
                wall,
            });
        }
        23 if d != 0 && d <= LIMIT / 16 => {
            return bank.park(Pending::Epoll {
                fd: a,
                until: b,
                out: c,
                count: d,
            });
        }
        27 => {
            bank.process(89, [a, 0, 0, 0])?;
            THREADS.lock().rows[bank.field(34) as usize].returning = true;
            return Ok(0);
        }
        28 if b == 32 && a != 0 && a & 7 == 0 => {
            bank.process(88, [0; 4])?;
            // SAFETY: The outer gate verified the signed module's output slot.
            unsafe {
                ptr::copy_nonoverlapping(bank.words().as_ptr(), a as *mut u64, 4);
            }
            return Ok(0);
        }
        _ => {}
    }
    let n = match (op, c) {
        (31, 0) => 44,
        (31, 3) => 48,
        (22, 0) => 36,
        (25, 6) | (26, 31..=33) => 28,
        (26, 34 | 36) => 16,
        (26, 35) => 32,
        _ => return Err(-38),
    };
    if b != n || a == 0 {
        return Err(-22);
    }
    let mut r = Args([0; 48]);
    // SAFETY: The outer gate validated this exact signed module data range.
    unsafe {
        ptr::copy_nonoverlapping(a as *const u8, r.0.as_mut_ptr(), n as usize);
    }
    match op {
        31 if c == 3 => bank.begin_select(&r),
        31 => bank.begin_poll(&r),
        22 => word_wait(bank, &r),
        25 if r.int(0) == 0 && r.word(20) == 0 => {
            let (id, options, status) = (r.int(4), r.int(8), r.word(12));
            match bank.wait_child(id, options, status) {
                Err(-11) => bank.park(Pending::Child {
                    id,
                    options,
                    status,
                }),
                other => other,
            }
        }
        26 => signal(bank, c, &r),
        _ => Err(-38),
    }
}

pub(in super::super) fn exec(task: u64, tid: u64) -> Result<()> {
    if !valid(task) || !valid(tid) {
        return Err(-22);
    }
    let bank = BANK.get().ok_or(-38)?;
    let mut all = THREADS.lock();
    let state = all.rows[tid as usize];
    if state.task != task || all.rows.iter().filter(|s| s.task == task).count() != 1 {
        return Err(-16);
    }
    bank.select(tid, state);
    bank.process(91, [0; 4])?;
    let rc = bank.forward(0, 9, 15, [0; 4]) as i64;
    if rc < 0 {
        return Err(rc);
    }
    // The old image cannot consume a private claim after successful exec.
    bank.forward(0, 21, 88, [0; 4]);
    all.words.remove(tid as usize);
    all.rows[tid as usize].wait = Pending::Idle;
    all.rows[tid as usize].returning = false;
    Ok(())
}

// Do not consume terminal input while testing readiness. A subsequent read
// takes the saved byte, including NUL, exactly once.
static INPUT: Mutex<Option<u64>> = Mutex::new(None);
pub(super) fn console_events(mask: u64) -> u64 {
    let mut ready = mask & 4;
    if mask & 0x41 != 0 {
        let mut input = INPUT.lock();
        if input.is_none() {
            *input = crate::resident::uart_get().ok();
        }
        if input.is_some() {
            ready |= mask & 0x41;
        }
    }
    ready
}
// The numeric FD alone is not a stable wait target. Files.21 returns an
// allocation generation and validates it on subsequent scans.
#[derive(Clone, Copy)]
struct PollRows {
    rows: [u64; 128],
    keys: [u64; 128],
}
static POLL: Mutex<[PollRows; 65]> = Mutex::new(
    [PollRows {
        rows: [0; 128],
        keys: [0; 128],
    }; 65],
);
impl Bank {
    fn begin_poll(&self, r: &Args) -> Result<i64> {
        let (out, n, to, set, size, form) = (
            r.word(0),
            r.word(8),
            r.word(16),
            r.word(24),
            r.word(32),
            r.int(40),
        );
        if n > 128 || out.checked_add(8 * n).is_none() {
            return Err(-22);
        }
        let mut until = u64::MAX;
        if form == 1 {
            if to != 0 {
                let ts = self.read::<16>(to)?;
                let sec = i64::from_le_bytes(ts[..8].try_into().unwrap());
                let ns = i64::from_le_bytes(ts[8..].try_into().unwrap());
                if sec < 0 || !(0..1_000_000_000).contains(&ns) {
                    return Err(-22);
                }
                until = now()
                    .saturating_add((sec as u64).saturating_mul(1_000_000_000))
                    .saturating_add(ns as u64);
            }
        } else if form == 0 && set == 0 {
            if to as i32 >= 0 {
                until = now().saturating_add((to as u32 as u64) * 1_000_000);
            }
        } else {
            return Err(-22);
        }
        if n != 0 {
            let mut poll = POLL.lock();
            let page = &mut poll[self.field(34) as usize];
            page.keys.fill(0);
            let dst = page.rows.as_mut_ptr();
            if !copy_user(self.field(21), false, out, dst as u64, n * 8) {
                return Err(-14);
            }
        }
        if set != 0 {
            if size != 8 {
                return Err(-22);
            }
            let mask = u64::from_le_bytes(self.read(set)?);
            self.process(86, [mask, 0, 0, 0])?;
        }
        let rc = self.scan_poll(out, n, until);
        if rc == Err(-11) {
            return self.park(Pending::Poll {
                out,
                n,
                until,
                masked: set != 0,
            });
        }
        if set != 0 {
            self.process(92, [0; 4])?;
        }
        rc
    }

    fn scan_poll(&self, out: u64, n: u64, until: u64) -> Result<i64> {
        let mut poll = POLL.lock();
        let page = &mut poll[self.field(34) as usize];
        let ready = self.scan_rows(page, n as usize, until)?;
        let rows = &page.rows;
        if n != 0 && !copy_user(self.field(21), true, out, rows.as_ptr() as u64, n * 8) {
            return Err(-14);
        }
        Ok(ready)
    }
    fn scan_rows(&self, page: &mut PollRows, n: usize, until: u64) -> Result<i64> {
        let mut ready = 0;
        for (entry, key) in page.rows[..n].iter_mut().zip(page.keys.iter_mut()) {
            let fd = *entry as i32;
            let flags = (*entry >> 32) & 0xffff;
            let events = if fd < 0 {
                0
            } else {
                let task = if *key == 0 { 0 } else { self.field(21) };
                let events = self.forward(0, 9, 21, [fd as u64, flags, task, *key]);
                if *key == 0 {
                    *key = self.field(8);
                }
                events
            };
            if (events as i64) < 0 {
                return Err(events as i64);
            }
            *entry = (*entry & 0xffff_ffff_ffff) | (events << 48);
            ready += i64::from(events != 0);
        }
        if ready == 0 && now() < until {
            return Err(-11);
        }
        Ok(ready)
    }
}

// Deferred cancellation interrupts an outstanding wait. A completion which
// already won keeps its value. The language runtime checks its cancel mask.
pub(in super::super) fn interrupt(tid: u64) {
    if !valid(tid) {
        return;
    }
    let mut states = THREADS.lock();
    let s = &mut states.rows[tid as usize];
    if matches!(s.wait, Pending::Idle | Pending::Sleep { .. }) {
        s.interrupted = true;
        return;
    }
    if !matches!(s.wait, Pending::Idle | Pending::Ready(_)) {
        if matches!(
            s.wait,
            Pending::Poll { masked: true, .. } | Pending::Select(_)
        ) && let Some(bank) = BANK.get()
        {
            let old = bank.field(34);
            bank.select(tid, *s);
            if let Pending::Select(sel) = s.wait {
                sel.remaining(bank);
                if sel.masked {
                    let _ = bank.process(92, [0; 4]);
                }
            } else {
                let _ = bank.process(92, [0; 4]);
            }
            if valid(old) {
                bank.select(old, states.rows[old as usize]);
            }
        }
        states.words.remove(tid as usize);
        states.rows[tid as usize].wait = Pending::Ready(-4);
        super::super::threads::ready(tid);
    }
}
