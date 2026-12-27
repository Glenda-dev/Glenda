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
    /// Match the exact first-namespace RAM object, not merely another
    /// authorized range of the same size. The caller still pins the source.
    pub fn scheduler_ram(&self, space: &Space<256>, h: u64) -> Result<(u64, u64)> {
        let oid = right(space, h, 1, 16 | 512)?;
        let slot = oid.checked_sub(FIRST_GRANT).ok_or(DENIED)?;
        let grant = self
            .grants()
            .nth(usize::try_from(slot).map_err(|_| DENIED)?)
            .ok_or(DENIED)?;
        if grant.kind != 1 || grant.ty != 1 || grant.aux[1] != 0 || grant.bytes < 2 * self.page() {
            return Err(DENIED);
        }
        Ok((grant.base, grant.bytes))
    }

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

/// Decode a single immutable GIC1 snapshot. The caller never holds a pointer
/// into TX after returning. A validated record does not authorize a mapping.
pub fn bind_record(tx: &crate::ipc::Control) -> Result<[u64; 12]> {
    if &tx[..8] != b"GIC1\x01\0\0\0"
        || tx[8..12] != 0x410u32.to_le_bytes()
        || tx[12..14] != 128u16.to_le_bytes()
        || tx[14..16] != 1u16.to_le_bytes()
    {
        return Err(-18);
    }
    if tx[24..32].iter().chain(&tx[120..]).any(|&v| v != 0) {
        return Err(INVALID);
    }
    Ok(core::array::from_fn(|i| {
        u64::from_le_bytes(tx[32 + i * 8..40 + i * 8].try_into().unwrap())
    }))
}

#[derive(Clone, Copy)]
pub(super) struct First {
    pub oid: u64,
    pub quantum: u64,
    pub period: u64,
    pub instance: u64,
}

impl<'a, const N: usize, const T: usize, const B: usize> Cpu<'a, N, T, B> {
    /// Reference a live first subject on its original bootstrap CPU. The
    /// caller has verified that FirstBudget owns the local timer. That meter
    /// alone charges actual elapsed time. This reference only withholds its
    /// utilization and cannot start the first subject a second time.
    pub fn bootstrap<const W: usize>(
        boot: &BootInfo<'_>,
        c: &mut Context<256, W>,
        key: &'a Identity,
    ) -> Result<Self> {
        use crate::invoke::{ADMIN, SELF, SPACE};
        if !c.boot_root
            || !c.admin
            || c.subject != 1
            || key.partition != c.space.partition()
            || right(c.space, SELF, 5, RUN)? != key.oid
            || key.oid != SELF
            || right(c.space, ADMIN, 4, 16)? != SPACE
        {
            return Err(DENIED);
        }
        let target = boot.resolve_scheduler(
            c.space,
            Request {
                number: INVOKE,
                handle: c.target,
                method: 0x417,
                args: [0; 4],
            },
        )?;
        if target.flags & 1 == 0 || target.hwid != boot.boot_cpu() {
            return Err(DENIED);
        }
        let mut cpu = Self::new(target.index, 1, c.space.lookup(c.target)?.oid);
        let instance = c.space.ensure_instance()?;
        cpu.attach(key, 1, 1)?;
        cpu.threads[0].as_mut().unwrap().state = State::Running;
        cpu.first = Some(First {
            oid: key.oid,
            quantum: boot.first_budget(),
            period: boot.first_period(),
            instance,
        });
        Ok(cpu)
    }
}
