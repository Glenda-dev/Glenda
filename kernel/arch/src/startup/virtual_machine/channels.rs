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
