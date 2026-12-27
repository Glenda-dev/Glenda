//! Resolve scheduler methods against the installed boot directory. The
//! original grant slot establishes object identity even when a live branch
//! uses a different handle. Neither the caller CPU nor a register operand
//! can redirect the request to another scheduler.
use super::*;
use crate::{
    boot::{BootInfo, Cpu as BootCpu},
    invoke::{FIRST_GRANT, INVOKE, NO_CALL, NO_METHOD, Request},
};

pub(super) fn check_args(r: Request) -> Result<()> {
    let used = match r.method as u32 {
        0x410 | 0x417 => 0,
        0x414 | 0x415 | 0x419 => 1,
        0x413 | 0x416 => 2,
        0x412 => 3,
        0x411 | 0x418 => 4,
        _ => return Err(NO_METHOD),
    };
    if r.method >> 32 != 0 || r.args[used..].iter().any(|&x| x != 0) {
        return Err(INVALID);
    }
    Ok(())
}

impl BootInfo<'_> {
    /// Call only with the effective protected first CSpace. Execute or pin
    /// the result before releasing its guard. This lookup conveys no RUN,
    /// memory or VM authority, and has no effect on the target core.
    pub fn resolve_scheduler(&self, space: &Space<256>, r: Request) -> Result<BootCpu> {
        if r.number != INVOKE {
            return Err(NO_CALL);
        }
        let op = r.method as u32;
        if !(0x410..=0x417).contains(&op) {
            return Err(NO_METHOD);
        }
        let oid = right(space, r.handle, 4, SCHED | if op == 0x416 { 16 } else { 0 })?;
        check_args(r)?;
        let slot = oid.checked_sub(FIRST_GRANT).ok_or(DENIED)?;
        let grant = self
            .grants()
            .nth(usize::try_from(slot).map_err(|_| DENIED)?)
            .ok_or(DENIED)?;
        if grant.kind != 6 || grant.ty != 4 || grant.rights & SCHED == 0 {
            return Err(DENIED);
        }
        self.cpus()
            .find(|cpu| u64::from(cpu.index) == grant.id && cpu.hwid == grant.aux[0])
            .ok_or(DENIED)
    }
}
