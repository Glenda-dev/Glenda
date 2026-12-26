//! Opt-in transport interoperability probe. There is no application or
//! transferable client here. A typed token is local to this live exchange.
use super::*;
pub(super) const GENERATIONS: [u64; 3] = [101, 102, 103];
const TUNNEL: &[u8] = b"\0KHR1\xffopaque stream";
const FILE: &[u8] = b"KHI read-only file\n";
const OUTPUT: &[u8] = b"KHI guest program 1\n";
struct Probe {
    step: u8,
    waiting: bool,
    blocked: bool,
    token: u64,
}
static PROBE: Mutex<Probe> = Mutex::new(Probe {
    step: 0,
    waiting: false,
    blocked: false,
    token: 0,
});

fn put<const N: usize>(v: &mut [u8], i: usize, b: [u8; N]) {
    v[i..i + N].copy_from_slice(&b)
}
fn u32_at(v: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(v[i..i + 4].try_into().unwrap())
}
fn u64_at(v: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(v[i..i + 8].try_into().unwrap())
}

impl Probe {
    fn id(&self) -> u64 {
        match self.step {
            0 => 4,
            1..=3 => 5,
            _ => 6,
        }
    }
    fn generation(&self) -> u64 {
        GENERATIONS[self.id() as usize - 4]
    }
    fn session(&self) -> u64 {
        if matches!(self.step, 2 | 3) {
            self.token
        } else {
            1
        }
    }
    fn method(&self) -> u32 {
        if matches!(self.step, 3 | 5) { 2 } else { 1 }
    }
    fn serial(&self) -> u64 {
        if self.step >= 4 {
            (self.step - 3) as u64
        } else {
            self.step as u64
        }
    }
    fn request(&self, b: &mut [u8]) -> u64 {
        if self.step == 0 {
            if b.len() < TUNNEL.len() {
                return BAD;
            }
            b[..TUNNEL.len()].copy_from_slice(TUNNEL);
            return TUNNEL.len() as u64;
        }
        if b.len() < 4224 {
            return BAD;
        }
        b[..128].fill(0);
        put(b, 0, *b"KHR1\x01\0\x01\0");
        put(b, 8, self.generation().to_le_bytes());
        put(b, 16, self.serial().to_le_bytes());
        put(b, 24, self.session().to_le_bytes());
        put(b, 32, self.method().to_le_bytes());
        match self.step {
            1 => {
                b[36] = 1;
                b[40] = 20;
                b[44] = 5;
                put(b, 64, 7u64.to_le_bytes());
                b[72] = 1;
                b[80] = 5;
                put(b, 84, *b"/motd");
                89
            }
            2 => {
                b[40] = 12;
                b[48] = 64;
                b[72] = 64;
                76
            }
            4 => {
                b[40] = 20;
                b[44] = 15;
                b[48] = 64;
                b[64] = 1;
                b[72] = 1;
                b[76] = 15;
                b[80] = 64;
                b[84] = 1;
                b[88] = 7;
                put(b, 92, *b"version");
                99
            }
            3 | 5 => 64,
            _ => BAD,
        }
    }
    fn accept(&mut self, b: &[u8]) -> bool {
        if self.step == 0 {
            return b == TUNNEL;
        }
        if b.len() < 64
            || b[..8] != *b"KHR1\x01\0\x02\0"
            || u64_at(b, 8) != self.generation()
            || u64_at(b, 16) != self.serial()
            || u64_at(b, 24) != self.session()
            || u32_at(b, 32) != self.method()
            || u32_at(b, 36) != u32::from(self.step == 1)
            || u32_at(b, 44) != 0
            || u32_at(b, 52) != 0
        {
            return false;
        }
        let n = u32_at(b, 40) as usize;
        let out = u32_at(b, 48) as usize;
        let token = u64_at(b, 56);
        if n > 64 || out > 64 || b.len() != 64 + n + out || (self.step != 1 && token != 0) {
            return false;
        }
        match self.step {
            1 if n == 16
                && out == 0
                && token > 1
                && self.token == 0
                && u64_at(b, 64) == 7
                && u64_at(b, 72) == 1 =>
            {
                self.token = token;
                true
            }
            2 => n == 4 && u32_at(b, 64) as usize == out && &b[68..] == FILE,
            3 => {
                if n != 0 || out != 0 {
                    return false;
                }
                self.token = 0;
                true
            }
            4 => {
                n == 16
                    && u64_at(b, 64) == 0
                    && u32_at(b, 72) as usize == out
                    && u32_at(b, 76) == 0
                    && &b[80..] == OUTPUT
            }
            5 => n == 0 && out == 0,
            _ => false,
        }
    }
}
pub(super) fn transfer(op: u64, key: u64, b: &mut [u8]) -> u64 {
    if NATIVE.load(Ordering::Acquire) {
        return WIRE.lock().transfer(op, key, b);
    }
    let mut p = PROBE.lock();
    if p.step >= 6 || key != (p.generation() << 8 | p.id()) {
        return BAD;
    }
    if op == 11 && !p.waiting {
        if !p.blocked {
            p.blocked = true;
            return 0;
        }
        let n = p.request(b);
        if n != BAD {
            p.waiting = true
        }
        return n;
    }
    if op == 12 && p.waiting && p.accept(b) {
        p.waiting = false;
        p.step += 1;
        return b.len() as u64;
    }
    BAD
}
pub(super) fn finish() -> Result<()> {
    if NATIVE.load(Ordering::Acquire) {
        return WIRE.lock().finish();
    }
    let p = PROBE.lock();
    if p.step != 6 || p.waiting || p.token != 0 || !p.blocked {
        return Err("incomplete channel probe");
    }
    log(format_args!(
        "GLENDA:KHR1 transport frames=5 tunnel=1 blocked=1 file={} agent={} closed=2",
        FILE.len(),
        OUTPUT.len()
    ));
    Ok(())
}

// Each transfer is a single chain. The second contract allows two
// outstanding session requests in this bounded workload.
// All bytes are copied. The gate cannot schedule Native or retain caller RAM.
use core::sync::atomic::AtomicBool;
static NATIVE: AtomicBool = AtomicBool::new(false);
static PENDING: AtomicBool = AtomicBool::new(false);
pub(super) fn ready() -> bool {
    PENDING.load(Ordering::Acquire)
}
pub(super) fn enable() {
    NATIVE.store(true, Ordering::Release)
}
static DISORDER: AtomicBool = AtomicBool::new(false);
pub(super) fn enable_disorder() {
    DISORDER.store(true, Ordering::Release);
    enable()
}
pub(super) fn disorder() -> bool {
    DISORDER.load(Ordering::Acquire)
}
pub(super) enum Event {
    Demand,
    Posted,
    Reply(usize),
}
enum Phase {
    Posted,
    Empty,
    Demand,
    Request,

    Reply,
}
struct Wire {
    phase: Phase,
    id: u64,
    n: usize,
    data: [u8; 4224],
    frames: usize,
    outstanding: u64,
    serial: u64,
}
static WIRE: Mutex<Wire> = Mutex::new(Wire {
    phase: Phase::Empty,
    id: 4,
    n: 0,
    data: [0; 4224],
    frames: 0,
    outstanding: 0,
    serial: 0,
});
impl Wire {
    fn transfer(&mut self, op: u64, key: u64, b: &mut [u8]) -> u64 {
        if !(4..=6).contains(&self.id) || key != (self.id | GENERATIONS[self.id as usize - 4] << 8)
        {
            return BAD;
        }
        match (op, &self.phase) {
            (11, Phase::Empty)
                if self.outstanding == 0
                    || (self.id == 5
                        && disorder()
                        && self.outstanding == 2
                        && self.serial == 1) =>
            {
                self.phase = Phase::Demand;
                PENDING.store(true, Ordering::Release);
                0
            }
            (11, Phase::Demand) => 0,
            (11, Phase::Request) if b.len() >= self.n => {
                b[..self.n].copy_from_slice(&self.data[..self.n]);
                self.outstanding |= 1 << self.serial;
                self.phase = Phase::Empty;
                if self.id == 5 && disorder() && self.serial == 2 {
                    self.phase = Phase::Posted;
                    PENDING.store(true, Ordering::Release);
                }
                self.n as u64
            }
            (12, Phase::Empty) if !b.is_empty() && b.len() <= self.data.len() => {
                let serial = if self.id == 4 {
                    1
                } else if b.len() >= 64 {
                    u64_at(b, 16)
                } else {
                    return BAD;
                };
                if serial >= 64 || self.outstanding & (1 << serial) == 0 {
                    return BAD;
                }
                self.outstanding &= !(1 << serial);
                self.data[..b.len()].copy_from_slice(b);
                self.n = b.len();
                self.phase = Phase::Reply;
                self.frames += 1;
                PENDING.store(true, Ordering::Release);
                b.len() as u64
            }
            _ => BAD,
        }
    }
    fn finish(&self) -> Result<()> {
        if self.id != 7
            || !matches!(self.phase, Phase::Empty)
            || self.outstanding != 0
            || self.frames != if disorder() { 8 } else { 6 }
            || ready()
        {
            return Err("unfinished native channels");
        }
        if disorder() {
            log(format_args!(
                "GLENDA:KHR1 clients=4 frames=7 tunnel=1 closed=3"
            ))
        } else {
            log(format_args!(
                "GLENDA:KHR1 clients=3 frames=5 tunnel=1 closed=2"
            ))
        }
        Ok(())
    }
}
pub(super) fn poll(b: &mut [u8; 4224]) -> Result<(u64, Event)> {
    let mut w = WIRE.lock();
    if !PENDING.swap(false, Ordering::AcqRel) {
        return Err("channel idle");
    }
    let n = match w.phase {
        Phase::Demand => Event::Demand,
        Phase::Posted => Event::Posted,
        Phase::Reply => {
            let n = w.n;
            b[..n].copy_from_slice(&w.data[..n]);
            Event::Reply(n)
        }
        _ => return Err("channel phase"),
    };
    w.phase = Phase::Empty;
    Ok((w.id, n))
}
pub(super) fn send(id: u64, b: &[u8]) -> core::result::Result<(), i64> {
    let mut w = WIRE.lock();
    if !matches!(w.phase, Phase::Empty) || w.id != id || b.is_empty() || b.len() > w.data.len() {
        return Err(-5);
    }
    let serial = if id == 4 {
        1
    } else if b.len() >= 64 {
        u64_at(b, 16)
    } else {
        return Err(-5);
    };
    if serial >= 64 || serial != w.serial + 1 || w.outstanding.count_ones() >= 2 {
        return Err(-5);
    }
    w.serial = serial;
    w.n = b.len();
    w.data[..b.len()].copy_from_slice(b);
    w.phase = Phase::Request;
    Ok(())
}
pub(super) fn advance(id: u64) -> Result<()> {
    let mut w = WIRE.lock();
    if !matches!(w.phase, Phase::Empty) || w.id != id {
        return Err("channel advance");
    }
    if w.outstanding != 0 {
        return Err("unfinished channel requests");
    }
    w.serial = 0;
    w.data.fill(0);
    w.id += 1;
    Ok(())
}

pub(super) fn enabled() -> bool {
    NATIVE.load(Ordering::Acquire)
}
