//! ABI 1, revision 10. The object owner supplies a protected control
//! snapshot, capability space, current execution facts and reserved output.
//! No user-supplied pointer or synthetic principal enters the dispatcher.
use super::*;
use crate::cspace::{Space, View};
use crate::invoke::{INVOKE, NO_CALL, NO_METHOD, Request, WRONG_TYPE};

const BAD_ABI: i64 = -18;
const Q: u64 = 1;
const CTL: u64 = 1 << 4;
const R: u64 = 1 << 5;
const W: u64 = 1 << 6;
const SIGNAL: u64 = 1 << 12;
const RUN: u64 = 1 << 14;
const BIND: u64 = 1 << 15;
const DOMAIN: u64 = 1 << 19;

/// Primary handle rights, also used by unsupported-feature dispatch.
pub fn required_rights(op: u32) -> Option<u64> {
    Some(match op {
        0x320 | 0x325 | 0x326 | 0x901 | 0x90c => CTL | BIND,
        0x321 | 0x328 | 0x902 | 0x90a => Q,
        0x322 | 0x327 | 0x909 | 0x90b => CTL,
        0x323 | 0x903 => R,
        0x324 | 0x904 => W,
        0x905 | 0x90d => RUN,
        0x906 => RUN | W,
        0x907 | 0x908 => SIGNAL,
        _ => return None,
    })
}

/// All fields are trusted owner inputs. The current VCPU object's Shape
/// must attest to this VM, even before Configure assigns a logical ID.
/// A binding reservation is held by the global thread owner. A permit
/// refers to one live execution decision, never an ID taken from Control.
pub struct Context<'a> {
    pub caller: Caller,
    pub host: Host,
    pub authority_oid: u64,
    pub counter: u64,
    pub guest_root: u64,
    pub binding: Option<Binding>,
    pub permit: Option<Permit>,
    pub ram: Option<&'a mut dyn PinnedRam>,
}

pub struct Permit {
    pub(super) decision: u64,
    pub(super) runner: Run,
    pub(super) budget: u64,
    pub host_cpu: u64,
    pub map_version: u64,
}

#[must_use = "the owner must retain pending and entry records until terminal"]
pub enum Outcome {
    Done(u64, u64),
    Pending(Ticket),
    /// Recheck with recall armed. Only a real exit or queued kick produces
    /// an OK reply, using Exit::publish. Release a failed intent explicitly.
    Enter(Run, u64),
}

type Control = [u8; 1024];

fn resolve<const N: usize>(space: &Space<N>, handle: u64, ty: u16, need: u64) -> Result<View, i64> {
    let v = space.lookup(handle)?;
    if v.ty != ty {
        return Err(WRONG_TYPE);
    }
    if v.rights & need != need {
        return Err(DENIED);
    }
    Ok(v)
}

pub(super) fn words<const N: usize>(bytes: &[u8]) -> [u64; N] {
    core::array::from_fn(|i| u64::from_le_bytes(core::array::from_fn(|j| bytes[i * 8 + j])))
}
pub(super) fn put(bytes: &mut [u8], data: &[u64]) {
    for (dest, x) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(data) {
        dest.copy_from_slice(&x.to_le_bytes())
    }
}
pub(super) fn input(tx: &Control, op: u32, stride: usize, limit: usize) -> Result<usize, i64> {
    let n = u16::from_le_bytes([tx[14], tx[15]]) as usize;
    let used = u16::from_le_bytes([tx[12], tx[13]]) as usize;
    if !(1..=limit).contains(&n) {
        return Err(RANGE);
    }
    if &tx[..8] != b"GIC1\x01\0\0\0" || tx[8..12] != op.to_le_bytes() || used != 32 + n * stride {
        return Err(BAD_ABI);
    }
    if tx[24..32].iter().chain(&tx[used..]).any(|&b| b != 0) {
        return Err(INVALID);
    }
    Ok(n)
}

pub(super) fn header(rx: &mut Control, op: u32, n: usize, stride: usize) {
    rx.fill(0);
    rx[..8].copy_from_slice(b"GIC1\x01\0\0\0");
    rx[8..12].copy_from_slice(&op.to_le_bytes());
    rx[12..14].copy_from_slice(&((32 + n * stride) as u16).to_le_bytes());
    rx[14..16].copy_from_slice(&(n as u16).to_le_bytes());
}

impl Exit {
    pub fn publish(self, rx: &mut Control) -> Outcome {
        header(rx, 0x905, 1, 128);
        put(&mut rx[32..], &self.words);
        Outcome::Done(self.words[0], self.words[3])
    }
}

impl Vm {
    /// Resolve, authorize and commit one call under the object-owner locks.
    /// Failure leaves RX unpublished. Pending is returned only after a
    /// shared CSpace ticket is reserved and the gate has closed.
    pub fn invoke<const N: usize>(
        &mut self,
        space: &mut Space<N>,
        req: Request,
        ctx: Context<'_>,
        tx: &Control,
        rx: &mut Control,
    ) -> Result<Outcome, i64> {
        if req.number != INVOKE {
            return Err(NO_CALL);
        }
        let op = req.method as u32;
        let need = required_rights(op).ok_or(NO_METHOD)?;
        let view = resolve(space, req.handle, (op >> 8) as u16, need)?;
        if req.method >> 32 != 0 {
            return Err(INVALID);
        }
        if ctx.guest_root != self.oid || (op < 0x900 && view.oid != self.oid) {
            return Err(WRONG_TYPE);
        }
        if ctx.host.features & 0x808 != 0x808
            || ((0x326..=0x328).contains(&op) && ctx.host.features & 4096 == 0)
        {
            return Err(UNSUPPORTED);
        }
        let used = match op {
            0x321 | 0x901 | 0x90a => 0,
            0x320 | 0x326 | 0x903 | 0x904 | 0x908 | 0x909 => 1,
            0x327 | 0x902 => 2,
            0x322 | 0x325 | 0x905 => 3,
            _ => 4,
        };
        if req.args[used..].iter().any(|&v| v != 0) {
            return Err(INVALID);
        }
        let [a, b, c, d] = req.args;
        let id = if op >= 0x902 {
            self.cpus[..self.plan.count]
                .iter()
                .position(|cpu| cpu.oid == view.oid)
                .ok_or(STALE)? as u64
        } else {
            0
        };
        let run = Run {
            caller: ctx.caller,
            id,
            generation: a,
        };
        let check_domain = |h| -> Result<(), i64> {
            if resolve(space, h, 4, DOMAIN)?.oid != ctx.authority_oid {
                return Err(DENIED);
            }
            Ok(())
        };
        let (v0, v1) = match op {
            0x320 => {
                check_domain(a)?;
                input(tx, op, 80, 1)?;
                self.setup(ctx.host, words(&tx[32..]))?
            }
            0x321 => {
                let info = self.info();
                header(rx, op, 1, 128);
                put(&mut rx[32..], &info);
                (info[1], info[2])
            }
            0x322 if c >= 3 => {
                let ticket = self.submit(
                    space,
                    ctx.caller.principal,
                    Drain::Gate {
                        vm: a,
                        seq: b,
                        action: c,
                    },
                )?;
                return Ok(Outcome::Pending(ticket));
            }
            0x322 => {
                let (state, seq) = self.gate(a, b, c, ctx.counter)?;
                (state as u64, seq)
            }
            0x323 | 0x324 => {
                if !(1..=992).contains(&d) {
                    return Err(RANGE);
                }
                let n = d as usize;
                let mut buf = [0; 992];
                if op == 0x324 {
                    if input(tx, op, 1, 992)? != n {
                        return Err(BAD_ABI);
                    }
                    buf[..n].copy_from_slice(&tx[32..32 + n]);
                }
                self.copy(a, b, c, op == 0x324, &mut buf[..n], ctx.ram.ok_or(DENIED)?)?;
                if op == 0x323 {
                    header(rx, op, n, 1);
                    rx[32..32 + n].copy_from_slice(&buf[..n]);
                }
                (d, 0)
            }
            0x326 => {
                input(tx, op, 80, 1)?;
                (
                    self.link(
                        space,
                        req.handle,
                        a,
                        words(&tx[32..]),
                        ctx.binding.ok_or(DENIED)?,
                    )?,
                    0,
                )
            }
            0x327 => {
                return Ok(Outcome::Pending(self.submit(
                    space,
                    ctx.caller.principal,
                    Drain::Unlink { vm: a, id: b },
                )?));
            }
            0x328 => (self.line(space, ctx.caller, req.args)?, 0),
            0x325 => {
                let n = input(tx, op, 24, 32)?;
                if c != n as u64 {
                    return Err(BAD_ABI);
                }
                let mut ops = [IrqOp {
                    target: 0,
                    intid: 0,
                    field: 0,
                    op: 0,
                    value: 0,
                }; 32];
                for (q, bytes) in ops[..n].iter_mut().zip(tx[32..].as_chunks::<24>().0.iter()) {
                    let [x, y, z] = words(bytes);
                    *q = IrqOp {
                        target: x as u32,
                        intid: (x >> 32) as u32,
                        field: y as u32,
                        op: (y >> 32) as u32,
                        value: z,
                    };
                }
                let result = self.irq(a, b, &mut ops[..n])?;
                *rx = *tx;
                for (q, dest) in ops[..n]
                    .iter()
                    .zip(rx[32..].as_chunks_mut::<24>().0.iter_mut())
                {
                    dest[16..].copy_from_slice(&q.value.to_le_bytes())
                }
                result
            }
            0x901 => {
                input(tx, op, 96, 1)?;
                let config = words::<12>(&tx[32..]);
                if resolve(space, config[0], 3, BIND)?.oid != self.oid {
                    return Err(DENIED);
                }
                check_domain(config[1])?;
                (self.configure(view.oid, config)?, 0)
            }
            0x902 => {
                if !(1..=31).contains(&b) {
                    return Err(RANGE);
                }
                let mut ds = [[0; 4]; 31];
                let (n, total) = list_regs(a, &mut ds[..b as usize])?;
                header(rx, op, n as usize, 32);
                for (r, dest) in ds[..n as usize]
                    .iter()
                    .zip(rx[32..].as_chunks_mut::<32>().0.iter_mut())
                {
                    put(dest, r)
                }
                (n, total)
            }
            0x903 | 0x904 => {
                let n = input(tx, op, 24, 41)?;
                let mut values = [[0; 3]; 41];
                for (r, bytes) in values[..n]
                    .iter_mut()
                    .zip(tx[32..].as_chunks::<24>().0.iter())
                {
                    *r = words(bytes)
                }
                self.registers(run, op == 0x904, &mut values[..n], ctx.counter)?;
                if op == 0x903 {
                    *rx = *tx;
                    for (r, dest) in values[..n]
                        .iter()
                        .zip(rx[32..].as_chunks_mut::<24>().0.iter_mut())
                    {
                        put(dest, r)
                    }
                }
                (n as u64, 0)
            }
            0x905 if b != 0 => return Ok(self.read_exit(run, b)?.publish(rx)),
            0x905 => {
                let permit = ctx.permit.ok_or(DENIED)?;
                if permit.runner != run || permit.budget == 0 {
                    return Err(DENIED);
                }
                if permit.decision <= self.decision {
                    return Err(STALE);
                }
                self.begin_run(run, permit.host_cpu, permit.map_version)?;
                self.decision = permit.decision;
                self.budget = permit.budget;
                return Ok(Outcome::Enter(run, c));
            }
            0x906 => {
                let generation = self.cpus[id as usize].generation;
                self.complete(Run { generation, ..run }, a, b, c, d)?;
                (0, 0)
            }
            0x907 => (self.inject(id, a, b, c, d)?, 0),
            0x908 => {
                self.kick(id, a)?;
                (0, 0)
            }
            0x909 => {
                return Ok(Outcome::Pending(self.submit(
                    space,
                    ctx.caller.principal,
                    Drain::Reset { id, generation: a },
                )?));
            }
            0x90a => {
                let (state, generation, info) = self.cpu_info(id)?;
                header(rx, op, 1, 64);
                put(&mut rx[32..], &info);
                (state, generation)
            }
            0x90b => {
                self.timer(id, a, b, c, d)?;
                (0, 0)
            }
            0x90c => {
                let thread = resolve(space, b, 5, Q | BIND)?;
                let notify = resolve(space, c, 7, SIGNAL)?;
                let binding = ctx.binding.ok_or(DENIED)?;
                if binding.owner.thread != thread.oid
                    || binding.notify_oid != notify.oid
                    || binding.mask != d
                    || binding.branch != thread.branch
                {
                    return Err(DENIED);
                }
                (self.bind(id, a, binding)?, 0)
            }
            0x90d => self.wake(run, b, c, d)?,
            _ => return Err(NO_METHOD),
        };
        Ok(Outcome::Done(v0, v1))
    }
}
