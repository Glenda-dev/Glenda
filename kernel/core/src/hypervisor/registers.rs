//! AArch64 VM1 register views. Never use a guest register as a host
//! translation or control register. The HAL separately owns the VMID,
//! stage-2 context, physical offsets and list registers.

use super::*;

pub type RegValue = [u64; 3];
pub type RegDesc = [u64; 4];
const COUNTS: [usize; 5] = [31, 5, 65, 24, 6];
const TOTAL: usize = 31 + 5 + 65 + 24 + 6;
const ALL: u64 = u64::MAX;
const PC: u64 = reg_id(2, 0);
const SP: u64 = reg_id(2, 1);
const SP_EL1: u64 = reg_id(4, 11);
const TLS1: u64 = reg_id(2, 4);
const TPIDRRO: u64 = reg_id(4, 23);

pub const fn reg_id(group: u16, index: u32) -> u64 {
    183 << 48 | (group as u64) << 32 | index as u64
}

fn desc(id: u64) -> Result<RegDesc, i64> {
    let group = (id >> 32) as u16;
    let index = id as u32 as usize;
    if id >> 48 != 183 || group == 0 || COUNTS.get(group as usize - 1).is_none_or(|&n| index >= n) {
        return Err(UNSUPPORTED);
    }
    let mask = match (group, index) {
        (2, 2) => 0xf000_03c0,
        (4, 16..=18) | (5, _) => 0,
        (4, 19 | 21) => 3,
        (4, 0) => 0x2008_101f,
        (4, 13) => 3 << 20,
        (4, 14) => 0x3ff,
        (4, 15) => u32::MAX as u64,
        _ => ALL,
    };
    Ok([id, 8, if mask == 0 { 1 } else { 7 }, mask])
}

pub fn list_regs(start: u64, out: &mut [RegDesc]) -> Result<(u64, u64), i64> {
    if !(1..=31).contains(&out.len()) || start > TOTAL as u64 {
        return Err(RANGE);
    }
    let ids = COUNTS
        .iter()
        .enumerate()
        .flat_map(|(i, &n)| (0..n).map(move |j| reg_id(i as u16 + 1, j as u32)));
    let mut count = 0;
    for (r, id) in out.iter_mut().zip(ids.skip(start as usize)) {
        *r = desc(id)?;
        count += 1;
    }
    Ok((count, TOTAL as u64))
}

#[derive(Clone)]
pub(super) struct System {
    pstate: u64,
    tls: u64,
    simd: [u64; 65],
    sys: [u64; 24],
}

impl Default for System {
    fn default() -> Self {
        let mut sys = [0; 24];
        // RES1 fields of the baseline EL1 control register. M is clear.
        sys[0] = 0x30d0_0800;
        sys[13] = 3 << 20;
        Self {
            pstate: 0x3c5,
            tls: 0,
            simd: [0; 65],
            sys,
        }
    }
}

fn alias(id: u64) -> u64 {
    match id {
        SP_EL1 => SP,
        TPIDRRO => TLS1,
        _ => id,
    }
}

impl run::Cpu {
    fn scalar(&mut self, id: u64) -> Result<&mut u64, i64> {
        let index = id as u32 as usize;
        match ((id >> 32) as u16, index) {
            (1, _) => Ok(&mut self.regs[index]),
            (2, 0) => Ok(&mut self.pc),
            (2, 1) => Ok(&mut self.sp),
            (2, 2) => Ok(&mut self.system.pstate),
            (2, 3) => Ok(&mut self.system.tls),
            (2, 4) => Ok(&mut self.system.sys[23]),
            (3, _) => Ok(&mut self.system.simd[index]),
            (4, _) => Ok(&mut self.system.sys[index]),
            _ => Err(UNSUPPORTED),
        }
    }

    fn permit_write(&self, id: u64) -> Result<(), i64> {
        if let Some(exit) = self.exit {
            match exit.words[3] {
                9 => {}
                4 if !(reg_id(1, 1)..=reg_id(1, 3)).contains(&id) => return Err(DENIED),
                _ if id == PC => return Err(DENIED),
                2 if matches!(exit.trap,Trap::Load{reg,..} if id==reg_id(1,reg as u32)) => {
                    return Err(DENIED);
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn ready(&self, limit: u64) -> bool {
        let sys = &self.system.sys;
        if self.pc & 3 != 0 || self.sp & 15 != 0 || self.system.pstate & 0x1f != 5 {
            return false;
        }
        if sys[0] & 1 == 0 {
            return self.pc < limit;
        }
        // VM1 baseline uses the 4-KiB granule in both translation regimes.
        let tcr = sys[3];
        (tcr >> 14) & 3 == 0
            && (tcr >> 30) & 3 == 2
            && (16..=39).contains(&(tcr & 63))
            && (16..=39).contains(&((tcr >> 16) & 63))
    }
}

impl Vm {
    pub fn virtual_count(&self, physical: u64) -> u64 {
        self.epoch.map_or(0, |start| physical.wrapping_sub(start))
    }

    /// Writes stage a private copy. Duplicate IDs, alias conflicts or
    /// changes to controlled bits roll back the entire request. The caller
    /// must hold management authority while no exit is outstanding.
    pub fn registers(
        &mut self,
        run: Run,
        write: bool,
        values: &mut [RegValue],
        physical: u64,
    ) -> Result<(), i64> {
        if !(1..=41).contains(&values.len()) {
            return Err(RANGE);
        }
        if !matches!(
            self.state,
            State::Preparing | State::Paused | State::Running | State::Pausing
        ) {
            return Err(BUSY);
        }
        let model = [
            self.plan.limit.trailing_zeros() as u64,
            self.version,
            self.plan.frequency,
            255,
            2,
            520,
        ];
        let virtual_now = self.virtual_count(physical);
        let cpu = self.cpu(run.id, run.generation)?;
        if cpu.executing || cpu.reset || !cpu.configured {
            return Err(BUSY);
        }
        if cpu.exit.is_some() {
            cpu.check(run.caller)?;
        }
        let mut staged = cpu.clone();
        let mut out = [0; 41];
        for (i, &[id, lo, hi]) in values.iter().enumerate() {
            let [_, _, _, mask] = desc(id)?;
            if hi != 0
                || (!write && lo != 0)
                || values[..i]
                    .iter()
                    .any(|p| p[0] == id || (alias(p[0]) == alias(id) && p[1] != lo))
            {
                return Err(INVALID);
            }
            let index = id as u32 as usize;
            let group = (id >> 32) as u16;
            if write {
                if mask == 0 {
                    return Err(DENIED);
                }
                staged.permit_write(id)?;
                let dest = staged.scalar(alias(id))?;
                if (*dest ^ lo) & !mask != 0
                    || (id == PC && lo & 3 != 0)
                    || (alias(id) == SP && lo & 15 != 0)
                    || (id == reg_id(4, 5) && lo & 2047 != 0)
                {
                    return Err(INVALID);
                }
                *dest = lo;
            } else {
                out[i] = match (group, index) {
                    (5, _) => model[index],
                    (4, 16) => run.id,
                    (4, 17) => 0x410f_d000,
                    (4, 18) => model[2],
                    (4, 19 | 21) => {
                        let ctl = staged.system.sys[index];
                        let count = if index == 19 { virtual_now } else { physical };
                        ctl | (((ctl & 1 != 0 && count >= staged.system.sys[index + 1]) as u64)
                            << 2)
                    }
                    _ => *staged.scalar(alias(id))?,
                };
            }
        }
        if write {
            if values
                .iter()
                .any(|v| v[0] >> 32 & 0xffff != 1 && v[0] != PC)
            {
                staged.validated = false;
            }
            *cpu = staged
        } else {
            for (v, value) in values.iter_mut().zip(out) {
                v[1] = value
            }
        }
        Ok(())
    }
}
