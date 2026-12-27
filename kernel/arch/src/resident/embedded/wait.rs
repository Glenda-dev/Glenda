//! The signed Linux wait trial delegates exactly four words on one
//! anonymous shared page. Linux slots are held here, never enqueued twice.
use super::*;
const FIRST: u64 = 0x3000008;
const SUBMIT: u64 = u64::MAX - 1;
const DELIVER: u64 = u64::MAX - 2;
#[derive(Clone, Copy)]
struct Hold {
    slot: usize,
    tid: u64,
    serial: u64,
}
pub(super) struct Words {
    held: [Option<Hold>; 4],
    pending: Option<(usize, [u64; 8])>,
    serial: u64,
}
impl Words {
    pub(super) fn new() -> Self {
        Self {
            held: [None; 4],
            pending: None,
            serial: 0,
        }
    }
    pub(super) fn blocked(&self, slot: usize) -> bool {
        self.held.iter().flatten().any(|h| h.slot == slot)
    }
    pub(super) fn ready(&self) -> bool {
        self.pending.is_none()
    }
    pub(super) fn empty(&self) -> bool {
        self.ready() && self.held.iter().all(Option::is_none)
    }
    pub(super) fn trap(
        &mut self,
        slot: usize,
        tid: u64,
        f: &Frame,
        vm: &mut Vm,
        p: &mut Packet,
    ) -> Check<bool> {
        let arg = |i: usize| f.regs[machine::INPUTS[i]];
        let address = arg(0);
        if f.regs[machine::NUMBER] != SYS_FUTEX || !(FIRST..FIRST + 16).contains(&address) {
            return Ok(false);
        }
        let op = arg(1);
        let i = ((address - FIRST) / 4) as usize;
        if !self.ready()
            || address & 3 != 0
            || op > 1
            || arg(2) != 1
            || vm.segment(4, address, 0, 0) != Ok(1)
        {
            return Err("wait grant");
        }
        let mut budget = 0;
        let mut observed = 0;
        if op == 0 {
            if tid < 2 || self.held[i].is_some() || vm.segment(4, address, slot as u64, 0) != Ok(1)
            {
                return Err("wait lease");
            }
            let mut word = [0; 4];
            let mut time = [0; 16];
            vm.read(address, &mut word, false)
                .map_err(|_| "wait word")?;
            vm.read(arg(3), &mut time, false)
                .map_err(|_| "wait deadline")?;
            observed = u32::from_le_bytes(word) as u64;
            let secs = u64::from_le_bytes(time[..8].try_into().unwrap());
            let nanos = u64::from_le_bytes(time[8..].try_into().unwrap());
            if secs > 180 || nanos >= 1_000_000_000 {
                return Err("wait duration");
            }
            budget = secs * 1_000_000_000 + nanos;
            if budget == 0 {
                return Err("wait requires finite time");
            }
        } else if tid != 1
            || self.held[i].is_some_and(|x| vm.segment(4, address, x.slot as u64, 1) != Ok(1))
        {
            return Err("wake lease");
        }
        self.serial = self.serial.checked_add(1).ok_or("wait serial")?;
        let req = [
            SUBMIT,
            op,
            tid,
            address,
            observed,
            arg(2),
            budget,
            self.serial,
        ];
        self.pending = Some((slot, req));
        p.fill(0);
        p[..8].copy_from_slice(&req);
        Ok(true)
    }
    pub(super) fn reply(&mut self, p: &Packet) -> Check<bool> {
        if let Some((slot, req)) = self.pending {
            if p[..8] != req || p[9..].iter().any(|&w| w != 0) {
                return Err("wait receipt");
            }
            let mut users = CONTEXTS.lock();
            let u = &mut users[slot];
            if u.identity[0] != req[2] || u.frame.regs[machine::NUMBER] != SYS_FUTEX {
                return Err("wait slot");
            }
            if req[1] == 0 && p[8] == 0 {
                self.held[((req[3] - FIRST) / 4) as usize] = Some(Hold {
                    slot,
                    tid: req[2],
                    serial: req[7],
                });
            } else {
                if (req[1] == 1 && p[8] > 1) || (req[1] == 0 && p[8] != (-11i64) as u64) {
                    return Err("wait return");
                }
                u.frame.regs[machine::OUTPUTS[0]] = p[8];
            }
            self.pending = None;
            return Ok(true);
        }
        if p[0] != DELIVER {
            return Ok(false);
        }
        if p[4..].iter().any(|&w| w != 0) || !(p[3] == 0 || p[3] == (-110i64) as u64) {
            return Err("wait outcome");
        }
        let x = self
            .held
            .iter_mut()
            .find(|x| x.is_some_and(|h| h.serial == p[1] && h.tid == p[2]))
            .ok_or("wait replay")?;
        let held = x.take().ok_or("wait gone")?;
        let mut users = CONTEXTS.lock();
        let u = &mut users[held.slot];
        if u.identity[0] != held.tid || u.frame.regs[machine::NUMBER] != SYS_FUTEX {
            return Err("wait wrong slot");
        }
        u.frame.regs[machine::OUTPUTS[0]] = p[3];
        log(format_args!(
            "GLENDA:WAIT delivered op={} tid={} result={}",
            p[1], p[2], p[3] as i64
        ));
        Ok(true)
    }
}
