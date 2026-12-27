//! The ABI 1 invocation path. Handles are resolved in the active
//! space, never using an identity supplied by the calling program.

use crate::{
    boot::{BootInfo, FREE, MMIO},
    cspace::Space,
};

pub const USER_SELF: u64 = 0x11;
pub(crate) const USER_SPACE: u64 = 0x13;
pub(crate) const USER_ADDRESS: u64 = 0x14;
pub const USER_NOTIFY: u64 = 0x15;
pub const USER_FRAME: u64 = 0x42;

pub const INVOKE: u64 = 0x474c_0001;
pub const SELF: u64 = 1;
pub const SPACE: u64 = 2;
pub const ADDRESS: u64 = 3;
pub const NOTIFY: u64 = 4;
pub const ADMIN: u64 = 5;
pub(crate) const FIRST_GRANT: u64 = 0x106;

const QUERY: u64 = 1;
const DUP: u64 = 2;
const GIVE: u64 = 4;
const REV: u64 = 8;
const CTL: u64 = 16;
const READ: u64 = 32;
const WRITE: u64 = 64;
const MAP: u64 = 256;
const CREATE: u64 = 512;
const WAIT: u64 = 1 << 13;
pub(crate) const SIGNAL: u64 = 1 << 12;
const RUN: u64 = 1 << 14;
const BIND: u64 = 1 << 15;
const SCHED: u64 = 1 << 17;
const IMPORT: u64 = 1 << 18;

pub const NO_CALL: i64 = -1;
pub const NO_METHOD: i64 = -2;
pub const BAD_HANDLE: i64 = -3;
pub const WRONG_TYPE: i64 = -4;
pub const DENIED: i64 = -5;
pub const TIMEOUT: i64 = -12;
pub const INVALID: i64 = -7;
pub const RANGE: i64 = -8;
pub const UNSUPPORTED: i64 = -17;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply(pub i64, pub u64, pub u64);

impl Reply {
    pub const fn error(code: i64) -> Self {
        Self(code, 0, 0)
    }
}

#[derive(Clone, Copy)]
pub struct Request {
    pub number: u64,
    pub handle: u64,
    pub method: u64,
    pub args: [u64; 4],
}

/// The authority context is selected by the active thread, before dispatch.
pub enum Context<'a> {
    First(&'a mut Space<256>),
    User(&'a mut Space<16>, UserRole),
}

/// Identical handle numbers in different spaces name distinct objects.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UserRole {
    Sender,
    Receiver,
}

impl UserRole {
    pub fn principal(self) -> u64 {
        match self {
            Self::Sender => 2,
            Self::Receiver => 3,
        }
    }

    pub fn space(self) -> Result<Space<16>, i64> {
        let mut space = Space::new(1);
        let base = (self.principal() - 1) << 12;
        space.install(USER_SELF, base + 1, 5, QUERY | WAIT | SIGNAL, true)?;
        space.install(USER_SPACE, base + 2, 4, QUERY, true)?;
        space.install(USER_ADDRESS, base + 3, 3, QUERY, true)?;
        space.install(USER_NOTIFY, base + 4, 7, QUERY | WAIT, true)?;
        if self == Self::Sender {
            space.install(USER_FRAME, base + 5, 2, QUERY, false)?;
        }
        Ok(space)
    }
}

#[derive(Clone, Copy)]
pub struct Grant {
    pub kind: u16,
    pub ty: u16,
    pub id: u64,
    pub rights: u64,
    pub base: u64,
    pub bytes: u64,
    pub aux: [u64; 4],
}

fn put16(data: &mut [u8], off: usize, value: u16) {
    data[off..off + 2].copy_from_slice(&value.to_le_bytes());
}
fn put32(data: &mut [u8], off: usize, value: u32) {
    data[off..off + 4].copy_from_slice(&value.to_le_bytes());
}
fn words(data: &mut [u8], off: usize, values: &[u64]) {
    for (chunk, value) in data[off..].as_chunks_mut::<8>().0.iter_mut().zip(values) {
        chunk.copy_from_slice(&value.to_le_bytes());
    }
}

fn header(data: &mut [u8], magic: &[u8; 4]) {
    data[..4].copy_from_slice(magic);
    put32(data, 4, 1);
}

fn control_header(out: &mut [u8; 1024], method: u32, count: u16, size: u16) {
    out.fill(0);
    header(out, b"GIC1");
    put32(out, 8, method);
    put16(out, 12, 32 + count * size);
    put16(out, 14, count);
}

fn known_method(op: u32) -> bool {
    matches!(op, 1..=7 | 0x101..=0x106 | 0x201..=0x203
        | 0x301..=0x30c | 0x310..=0x314 | 0x320..=0x328 | 0x401..=0x40d
        | 0x410..=0x419 | 0x420..=0x426 | 0x430..=0x436
        | 0x501..=0x504 | 0x510..=0x518 | 0x520..=0x52d
        | 0x601..=0x615 | 0x701..=0x703 | 0x705 | 0x801..=0x803 | 0x901..=0x90d)
}

fn modify<const N: usize>(space: &mut Space<N>, principal: u64, req: Request) -> Reply {
    let op = req.method;
    let [a, b, c, d] = req.args;
    if c != 0 || d != 0 || (!matches!(op, 3 | 0x501) && b != 0) || (matches!(op, 4 | 5) && a != 0) {
        return Reply::error(INVALID);
    }
    let result = match op {
        3 => space.derive(req.handle, a, b).map(|h| Reply(0, h, 0)),
        4 => space.close(req.handle).map(|_| Reply(0, 0, 0)),
        5 => space
            .revoke(principal, req.handle)
            .map(|t| Reply(-16, t, 0)),
        7 => space
            .restrict(principal, req.handle, a)
            .map(|t| Reply(-16, t, 0)),
        0x501 => space.progress_reply(principal, a),
        0x502 => space.finish_reply(principal, a),
        _ => unreachable!(),
    };
    result.unwrap_or_else(Reply::error)
}

impl BootInfo<'_> {
    /// Iterate in kind/id order. This operation never creates new authority.
    pub fn grants(&self) -> impl Iterator<Item = Grant> + '_ {
        let memory = [FREE, MMIO].into_iter().flat_map(|kind| {
            self.memory()
                .enumerate()
                .filter(move |(_, r)| r.kind == kind && (kind == FREE || r.flags & 32 != 0))
                .map(|(i, r)| Grant {
                    kind: if r.kind == FREE { 1 } else { 2 },
                    ty: 1,
                    id: i as u64,
                    rights: QUERY | DUP | GIVE | REV | CTL | CREATE,
                    base: r.pa,
                    bytes: r.bytes,
                    aux: [r.node as u64, r.attr as u64, r.resource as u64, 0],
                })
        });
        let mut last_id = 0;
        let modules = core::iter::from_fn(move || {
            let next = self
                .modules()
                .filter(|m| m.flags & 1 != 0 && m.id > last_id)
                .min_by_key(|m| m.id)?;
            last_id = next.id;
            let pages = self
                .memory()
                .find(|r| r.kind == crate::boot::MODULE && r.resource == next.id)?;
            Some(Grant {
                kind: 3,
                ty: 2,
                id: next.id as u64,
                rights: QUERY | DUP | GIVE | READ | MAP,
                base: next.pa,
                bytes: next.bytes,
                aux: [next.kind as u64, pages.bytes, 0, 0],
            })
        });
        let cpus = self.cpus().map(|c| Grant {
            kind: 6,
            ty: 4,
            id: c.index as u64,
            rights: QUERY | DUP | GIVE | REV | CTL | SCHED,
            base: 0,
            bytes: 0,
            aux: [
                c.hwid,
                c.node as u64,
                c.flags as u64,
                1_000_000_000u64.div_ceil(self.clock_hz()),
            ],
        });
        let platform = self.platform().map(|(kind, region, len)| Grant {
            kind: 8,
            ty: 2,
            id: 0,
            rights: QUERY | DUP | GIVE | READ | MAP,
            base: 0,
            bytes: len,
            aux: [kind as u64, region.bytes, 0, 0],
        });
        let host = (self.features() & 0x808 == 0x808).then_some(Grant {
            kind: 7,
            ty: 4,
            id: 0,
            rights: QUERY | DUP | GIVE | REV | (1 << 19),
            base: 0,
            bytes: 0,
            aux: [self.machine() as u64, 32, (1 << 12) | (1 << 21), 0],
        });
        memory
            .chain(modules)
            .chain(cpus)
            .chain(host)
            .chain(platform)
    }

    /// Publish a new GQR1/GST1 pair. The caller holds the only writer for the
    /// private alias and must complete publication before making it runnable.
    pub fn initialize_rx(&self, rx: &mut [u8], invoke_va: u64) -> Result<(), i64> {
        if rx.len() as u64 != self.window_bytes() || invoke_va == 0 {
            return Err(RANGE);
        }
        self.write_window(
            rx,
            [self.tx(), self.rx()],
            [SELF, SPACE, ADDRESS, NOTIFY],
            invoke_va,
            1,
        )
    }

    /// Initialize an ordinary isolated thread without an admin or host entry.
    pub fn initialize_user_rx(
        &self,
        rx: &mut [u8],
        tx_va: u64,
        rx_va: u64,
        role: UserRole,
    ) -> Result<(), i64> {
        if rx.len() as u64 != self.window_bytes() || tx_va == rx_va {
            return Err(RANGE);
        }
        self.write_window(
            rx,
            [tx_va, rx_va],
            [USER_SELF, USER_SPACE, USER_ADDRESS, USER_NOTIFY],
            0,
            role.principal(),
        )
    }

    fn write_window(
        &self,
        rx: &mut [u8],
        [tx_va, rx_va]: [u64; 2],
        handles: [u64; 4],
        invoke_va: u64,
        principal: u64,
    ) -> Result<(), i64> {
        let [thread, space, address, notify] = handles;
        let (admin, grants) = if invoke_va == 0 {
            (0, 0)
        } else {
            (ADMIN, self.grants().count() as u64)
        };
        rx.fill(0);
        header(rx, b"GQR1");
        put32(rx, 8, 256);
        rx[12] = self.order() as u8;
        rx[13] = self.page_shift();
        put16(rx, 14, self.machine());
        let cpu = self
            .cpus()
            .find(|c| c.hwid == self.boot_cpu())
            .ok_or(INVALID)?;
        words(
            rx,
            16,
            &[
                self.window_bytes(),
                1,
                self.features(),
                tx_va,
                rx_va,
                notify,
                0,
                0,
                cpu.index as u64,
            ],
        );
        words(rx, 192, &[1]);
        header(&mut rx[256..], b"GST1");
        words(
            rx,
            264,
            &[
                thread,
                space,
                address,
                notify,
                admin,
                1,
                principal,
                self.nonce(),
                grants,
                self.cpu_count(),
                self.clock_hz(),
                self.features(),
                self.va_bits() as u64,
                self.pa_bits() as u64,
                invoke_va,
            ],
        );
        Ok(())
    }

    /// Construct the initial table in its final storage before publishing
    /// StartInfo. Resource names remain fixed even if a handle is closed.
    pub fn install_first(&self, space: &mut Space<256>) -> Result<(), i64> {
        if self.grants().count() > 250 {
            return Err(crate::cspace::NO_RESOURCE);
        }
        for (h, oid, ty, rights) in [
            (SELF, SELF, 5, QUERY | WAIT | SIGNAL | RUN | CTL | BIND),
            (SPACE, SPACE, 4, QUERY | CREATE),
            (ADDRESS, ADDRESS, 3, QUERY | READ | WRITE | MAP | BIND | CTL),
            (NOTIFY, NOTIFY, 7, QUERY | WAIT | SIGNAL | BIND),
            (ADMIN, SPACE, 4, QUERY | CTL | CREATE | IMPORT | BIND),
        ] {
            space.install(h, oid, ty, rights, true)?;
        }
        for (i, g) in self.grants().enumerate() {
            let handle = FIRST_GRANT + i as u64;
            space.install(handle, handle, g.ty, g.rights, false)?;
        }
        Ok(())
    }

    pub fn now_ns(&self, ticks: u64) -> u64 {
        self.clock_scale().nanos(ticks)
    }

    /// Dispatch a register snapshot. A caller must supply its own RX control
    /// writer. Failed requests neither overwrite control nor leak stale values.
    pub fn invoke(&self, ctx: Context, req: Request, ticks: u64, out: &mut [u8; 1024]) -> Reply {
        let op = req.method as u32;
        if req.number != INVOKE {
            return Reply::error(NO_CALL);
        }
        if !known_method(op) {
            return Reply::error(NO_METHOD);
        }
        let resolved = match &ctx {
            Context::First(space) => space.lookup(req.handle),
            Context::User(space, _) => space.lookup(req.handle),
        };
        let view = match resolved {
            Ok(view) => view,
            Err(code) => return Reply::error(code),
        };
        let (ty, rights, oid, branch, tag) =
            (view.ty as u64, view.rights, view.oid, view.branch, view.tag);
        if op >> 8 != 0 && (op >> 8) as u64 != ty {
            return Reply::error(WRONG_TYPE);
        }
        let need = match op {
            1 | 2 | 0x101 | 0x104 | 0x201 | 0x301 | 0x407..=0x409 => QUERY,
            3 => DUP,
            4 | 7 => 0,
            0x501 | 0x502 => {
                let current = match &ctx {
                    Context::First(_) => SELF,
                    Context::User(_, _) => USER_SELF,
                };
                if req.handle != current {
                    return Reply::error(DENIED);
                }
                WAIT
            }
            5 => REV,
            6 => CTL,
            0x102 | 0x105 => CREATE,
            0x103 | 0x106 => CTL,
            0x40d => {
                if !matches!(&ctx, Context::First(_)) || req.handle != ADMIN {
                    return Reply::error(DENIED);
                }
                CTL | BIND
            }
            0x202 => READ,
            0x203 => WRITE,
            0x401 | 0x402 | 0x406 | 0x40a | 0x40b | 0x418 | 0x419 => {
                if !matches!(&ctx, Context::First(_)) || req.handle != ADMIN {
                    return Reply::error(DENIED);
                }
                CTL
            }
            0x416 => SCHED | CTL,
            0x410..=0x415 | 0x417 => SCHED,
            0x420..=0x426 => crate::irq::IRQ,
            0x430..=0x436 => crate::dma::DOMAIN,
            0x314 => MAP,
            // The boot dispatcher has no live domain-3 object owner. Check
            // primary rights before returning UNSUPPORTED for VM calls.
            _ => match crate::hypervisor::required_rights(op) {
                Some(need) => need,
                None => return Reply::error(UNSUPPORTED),
            },
        };
        if rights & need != need {
            return Reply::error(DENIED);
        }
        if req.method >> 32 != 0 {
            return Reply::error(INVALID);
        }
        let [a, b, c, d] = req.args;
        if matches!(op, 1 | 2 | 0x407 | 0x408) && req.args != [0; 4] {
            return Reply::error(INVALID);
        }
        match op {
            1 => Reply(0, ty, rights),
            2 => {
                control_header(out, op, 1, 64);
                words(out, 32, &[oid, ty, rights, 1, branch, 1, tag, 1]);
                Reply(0, 0, 0)
            }
            3..=5 | 7 | 0x501 | 0x502 => {
                let reply = match ctx {
                    Context::First(space) => modify(space, 1, req),
                    Context::User(space, role) => modify(space, role.principal(), req),
                };
                // An already terminal result wins even at the deadline.
                if op == 0x501
                    && reply.0 == crate::cspace::AGAIN
                    && b != 0
                    && b <= self.now_ns(ticks)
                {
                    Reply::error(TIMEOUT)
                } else {
                    reply
                }
            }
            0x401 => {
                let Context::First(space) = ctx else {
                    return Reply::error(DENIED);
                };
                if c != 0 || d != 0 {
                    return Reply::error(INVALID);
                }
                let count = self.grants().count() as u64;
                if !(1..=10).contains(&b) || a > count {
                    return Reply::error(RANGE);
                }
                let n = b.min(count - a);
                control_header(out, op, n as u16, 96);
                for (i, g) in self.grants().enumerate().skip(a as usize).take(n as usize) {
                    let off = 32 + (i - a as usize) * 96;
                    put16(out, off, g.kind);
                    put16(out, off + 2, g.ty);
                    let h = FIRST_GRANT + i as u64;
                    let (handle, rights) = match space.lookup(h) {
                        Ok(v) => (h, v.rights),
                        Err(_) => {
                            put32(out, off + 4, 1);
                            (0, 0)
                        }
                    };
                    words(out, off + 8, &[g.id, handle, rights, g.base, g.bytes]);
                    words(out, off + 48, &g.aux);
                }
                Reply(0, n, count)
            }
            0x407 => Reply(0, self.now_ns(ticks), self.clock_hz()),
            0x408 => Reply(0, self.features(), self.machine() as u64),
            0x409 if a == 3 => {
                let auth = match &ctx {
                    Context::First(s) => s.lookup(b),
                    Context::User(s, _) => s.lookup(b),
                };
                let auth = match auth {
                    Err(e) => return Reply::error(e),
                    Ok(v) if v.ty != 4 => return Reply::error(WRONG_TYPE),
                    Ok(v) if v.rights & (1 << 19) == 0 => return Reply::error(DENIED),
                    Ok(v) => v,
                };
                if d != 0 {
                    return Reply::error(INVALID);
                }
                if self.features() & 0x808 != 0x808 {
                    return Reply::error(UNSUPPORTED);
                }
                if !self
                    .grants()
                    .enumerate()
                    .any(|(i, g)| g.kind == 7 && auth.oid == FIRST_GRANT + i as u64)
                {
                    return Reply::error(DENIED);
                }
                if c > 1 {
                    return Reply::error(RANGE);
                }
                control_header(out, op, (1 - c) as u16, 96);
                if c == 0 {
                    words(
                        out,
                        32,
                        &[
                            3,
                            12,
                            32,
                            3,
                            4096,
                            4096,
                            (1 << 12) | (1 << 21),
                            1,
                            0x1e150c,
                            0x020909,
                            0x0c0c0c,
                            2,
                        ],
                    );
                }
                Reply(0, 1 - c, 1)
            }
            _ => Reply::error(UNSUPPORTED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_exactly_the_frozen_method_numbers() {
        let snapshot = include_str!("../../../interfaces/core/methods.tsv");
        let mut expected = snapshot
            .lines()
            .skip(1)
            .map(|line| u32::from_str_radix(line.split('\t').next().unwrap(), 16).unwrap());
        for op in (0..=65535).filter(|op| known_method(*op)) {
            assert_eq!(Some(op), expected.next());
        }
        assert_eq!(expected.next(), None);
    }
}
