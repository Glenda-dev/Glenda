//! GIC virtual source state. The HAL must reconcile hardware-owned entries
//! before a conflicting batch, or report AGAIN without committing the batch.

use super::*;

const GLOBAL: u32 = u32::MAX;
const SHARED: usize = 32 * MAX_CPU;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct IrqOp {
    pub target: u32,
    pub intid: u32,
    pub field: u32,
    pub op: u32,
    pub value: u64,
}

#[derive(Default, Clone, Copy)]
struct Source {
    enabled: bool,
    priority: u8,
    edge: bool,
    route: u8,
    line: bool,
    latch: bool,
    active: u8,
}

impl Source {
    fn pending(self) -> bool {
        self.line || self.latch
    }
}

pub(super) struct Distributor {
    pub seq: u64,
    enabled: bool,
    asleep: [bool; MAX_CPU],
    sources: [Source; SHARED + 224],
}

impl Default for Distributor {
    fn default() -> Self {
        Self {
            seq: 0,
            enabled: false,
            asleep: [true; MAX_CPU],
            sources: [Source::default(); SHARED + 224],
        }
    }
}

impl Distributor {
    pub(super) fn line_idle(&self, intid: u32) -> bool {
        let s = self.sources[SHARED + intid as usize - 32];
        !s.edge && !s.line && s.active == 0
    }
    pub(super) fn line_high(&self, intid: u32) -> bool {
        self.sources[SHARED + intid as usize - 32].line
    }

    pub fn initialize(&mut self) {
        self.seq = 1;
        for (i, s) in self.sources[..SHARED].iter_mut().enumerate() {
            s.edge = i % 32 < 16;
            s.route = (i / 32) as u8;
        }
    }

    pub fn reset(&mut self, id: usize) -> Result<(), i64> {
        if self.sources[SHARED..]
            .iter()
            .any(|s| s.active as usize == id + 1)
        {
            return Err(BUSY);
        }
        self.seq = self.seq.checked_add(1).ok_or(EXHAUSTED)?;
        self.asleep[id] = true;
        for (i, s) in self.sources[id * 32..id * 32 + 32].iter_mut().enumerate() {
            *s = Source {
                edge: i < 16,
                route: id as u8,
                ..Source::default()
            };
        }
        Ok(())
    }

    fn index(q: IrqOp, count: usize) -> Result<usize, i64> {
        let t = q.target as usize;
        match (q.field, q.intid) {
            (11, GLOBAL) if q.target == GLOBAL => Ok(0),
            (12, GLOBAL) if t < count => Ok(0),
            (11 | 12, _) => Err(RANGE),
            (_, 0..=31) if t < count => Ok(t * 32 + q.intid as usize),
            (_, 32..=255) if q.target == GLOBAL => Ok(SHARED + q.intid as usize - 32),
            _ => Err(RANGE),
        }
    }

    fn validate(&self, q: IrqOp, count: usize) -> Result<usize, i64> {
        let i = Self::index(q, count)?;
        let s = self.sources[i];
        let (f, op, v) = (q.field, q.op, q.value);
        if !(1..=13).contains(&f)
            || op > 3
            || (op == 0 && v != 0)
            || (op >= 2 && v != 1)
            || (matches!(f, 4 | 13) && i < SHARED)
        {
            return Err(INVALID);
        }
        if op == 0 && f != 13 {
            return Ok(i);
        }
        match f {
            1 | 11 if v <= 1 => {}
            2 if op == 1 && v <= 248 && v & 7 == 0 => {}
            3 if op == 1 && v <= 1 => {
                if (q.intid < 16 && v == 0) || (matches!(q.intid, 27 | 30 | 31) && v != 0) {
                    return Err(INVALID);
                }
                if s.edge != (v == 1) && (s.active != 0 || s.line) {
                    return Err(BUSY);
                }
            }
            4 if op == 1 => {
                if v >= count as u64 {
                    return Err(RANGE);
                }
            }
            5 if op == 1 && v <= 1 && !s.edge && !matches!(q.intid, 0..=15 | 27 | 30 | 31) => {}
            6 | 10 if op >= 2 => {}
            12 if op == 1 && v <= 1 => {}
            13 if op == 1 && v == 0 => {
                if s.active != 0 || s.enabled {
                    return Err(BUSY);
                }
            }
            _ => return Err(INVALID),
        }
        Ok(i)
    }

    fn apply(&mut self, i: usize, q: IrqOp) -> u64 {
        let s = &mut self.sources[i];
        let set = q.op != 3 && q.value != 0;
        if q.op != 0 {
            match q.field {
                1 => s.enabled = set,
                2 => s.priority = q.value as u8,
                3 => s.edge = set,
                4 => s.route = q.value as u8,
                5 => s.line = set,
                6 => s.latch = set,
                10 if !set => s.active = 0,
                10 if s.active == 0 => s.active = s.route + 1,
                11 => self.enabled = set,
                12 => self.asleep[q.target as usize] = set,
                13 => {
                    s.line = false;
                    s.latch = false;
                }
                _ => {}
            }
        }
        match q.field {
            1 => s.enabled as u64,
            2 => s.priority as u64,
            3 => s.edge as u64,
            4 => s.route as u64,
            5 => s.line as u64,
            6 => s.latch as u64,
            7 => s.active as u64,
            8 => s.pending() as u64,
            9 => 1,
            10 => (s.active != 0) as u64,
            11 => self.enabled as u64,
            12 => self.asleep[q.target as usize] as u64,
            _ => 0,
        }
    }
}

impl Vm {
    pub(super) fn commit_line(&mut self, intid: u32, level: bool) -> Result<u64, i64> {
        let source = &mut self.irq.sources[SHARED + intid as usize - 32];
        if source.line != level {
            self.irq.seq = self.irq.seq.checked_add(1).ok_or(EXHAUSTED)?;
            source.line = level;
            self.update_wake();
        }
        Ok(self.irq.seq)
    }

    pub fn irq(&mut self, vm: u64, expected: u64, ops: &mut [IrqOp]) -> Result<(u64, u64), i64> {
        self.accepting()?;
        if vm != self.oid || (expected != 0 && expected != self.irq.seq) {
            return Err(STALE);
        }
        if !(1..=32).contains(&ops.len()) {
            return Err(RANGE);
        }
        let write = ops[0].op != 0;
        let mut indices = [0; 32];
        for (i, &q) in ops.iter().enumerate() {
            if (q.op != 0) != write {
                return Err(INVALID);
            }
            indices[i] = self.irq.validate(q, self.plan.count)?;
            if write
                && (matches!(q.field, 5 | 13) || q.field == 3 && q.value != 0)
                && self.links.exclusive(q.intid)
            {
                return Err(DENIED);
            }
            for p in &ops[..i] {
                if p.target == q.target
                    && p.intid == q.intid
                    && (q.field == p.field
                        || (write
                            && (q.field == 13
                                || p.field == 13
                                || (matches!(q.field, 3 | 5)
                                    && matches!(p.field, 3 | 5)
                                    && (q.field == 3 && q.value == 1
                                        || p.field == 3 && p.value == 1)))))
                {
                    return Err(INVALID);
                }
            }
        }
        if write {
            self.irq.seq = self.irq.seq.checked_add(1).ok_or(EXHAUSTED)?;
        }
        for (q, i) in ops.iter_mut().zip(indices) {
            q.value = self.irq.apply(i, *q);
        }
        if write {
            self.update_wake()
        }
        Ok((self.irq.seq, ops.len() as u64))
    }

    fn update_wake(&mut self) {
        let mut targets = 0u64;
        if self.irq.enabled {
            for s in &self.irq.sources {
                if s.enabled && s.pending() && !self.irq.asleep[s.route as usize] {
                    targets |= 1 << s.route;
                }
            }
        }
        for (id, c) in self.cpus[..self.plan.count].iter_mut().enumerate() {
            if targets & (1 << id) == 0 {
                c.causes &= !1
            } else if c.causes & 1 == 0 {
                c.event(1)
            }
        }
    }

    /// Called on a generation-checked timer sample, both on and off CPU.
    pub fn timers(
        &mut self,
        id: u64,
        generation: u64,
        virtual_due: bool,
        physical_due: bool,
    ) -> Result<(), i64> {
        self.accepting()?;
        let c = self.cpu(id, generation)?;
        if c.reset || !c.configured || c.stopped {
            return Err(BUSY);
        }
        let p = id as usize * 32;
        let irq = &mut self.irq;
        if irq.sources[p + 27].line == virtual_due && irq.sources[p + 30].line == physical_due {
            return Ok(());
        }
        irq.seq = irq.seq.checked_add(1).ok_or(EXHAUSTED)?;
        irq.sources[p + 27].line = virtual_due;
        irq.sources[p + 30].line = physical_due;
        let c = &mut self.cpus[id as usize];
        if virtual_due || physical_due {
            c.event(2)
        } else {
            c.causes &= !2
        }
        self.update_wake();
        Ok(())
    }
}

/// A delivery candidate selected by the HAL after checking architectural
/// masks. The (CPU, INTID) pair never names a physical interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub intid: u32,
    pub priority: u8,
    pub irq_seq: u64,
}

impl Vm {
    /// Select without consuming. A full hardware list cannot drop pending
    /// state. The HAL synchronizes any outstanding hardware copies first.
    pub fn candidate(&self, id: u64, priority_mask: u8) -> Option<Delivery> {
        if self.accepting().is_err()
            || id >= self.plan.count as u64
            || !self.irq.enabled
            || self.irq.asleep[id as usize]
        {
            return None;
        }
        self.irq
            .sources
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.enabled
                    && s.route as u64 == id
                    && s.pending()
                    && s.active == 0
                    && s.priority < priority_mask
            })
            .map(|(i, s)| Delivery {
                intid: if i < SHARED { i % 32 } else { i - SHARED + 32 } as u32,
                priority: s.priority,
                irq_seq: self.irq.seq,
            })
            .min_by_key(|d| (d.priority, d.intid))
    }

    /// Apply the guest's acknowledgement after synchronizing the CPU
    /// interface. Priority drop alone does not call deactivate.
    pub fn activate(&mut self, id: u64, delivery: Delivery) -> Result<(), i64> {
        if self.candidate(id, 255) != Some(delivery) {
            return Err(STALE);
        }
        let s = self.source(id, delivery.intid)?;
        self.irq.seq = self.irq.seq.checked_add(1).ok_or(EXHAUSTED)?;
        self.irq.sources[s].active = id as u8 + 1;
        self.irq.sources[s].latch = false;
        self.update_wake();
        Ok(())
    }

    pub fn deactivate(&mut self, id: u64, intid: u32) -> Result<(), i64> {
        let i = self.source(id, intid)?;
        if self.irq.sources[i].active as u64 != id + 1 {
            return Err(STALE);
        }
        self.irq.seq = self.irq.seq.checked_add(1).ok_or(EXHAUSTED)?;
        self.irq.sources[i].active = 0;
        self.update_wake();
        Ok(())
    }

    fn source(&self, id: u64, intid: u32) -> Result<usize, i64> {
        if id >= self.plan.count as u64 || intid >= 256 {
            return Err(RANGE);
        }
        Ok(if intid < 32 {
            id as usize * 32 + intid as usize
        } else {
            SHARED + intid as usize - 32
        })
    }

    pub fn inject(
        &mut self,
        id: u64,
        generation: u64,
        vector: u64,
        kind: u64,
        data: u64,
    ) -> Result<u64, i64> {
        self.accepting()?;
        if data != 0 || !(1..=4).contains(&kind) {
            return Err(INVALID);
        }
        if matches!(vector, 0..=15 | 27 | 30) || (vector == 31) != (kind == 4) {
            return Err(DENIED);
        }
        let i = self.source(id, u32::try_from(vector).map_err(|_| RANGE)?)?;
        if self.links.exclusive(vector as u32) {
            return Err(DENIED);
        }
        let s = self.irq.sources[i];
        if s.route as u64 != id || (kind == 1) != s.edge {
            return Err(DENIED);
        }
        let c = self.cpu(id, generation)?;
        if !c.configured || c.reset || c.stopped {
            return Err(BUSY);
        }
        let irq_id = c.irq_id.checked_add(1).ok_or(EXHAUSTED)?;
        self.irq.seq = self.irq.seq.checked_add(1).ok_or(EXHAUSTED)?;
        self.cpus[id as usize].irq_id = irq_id;
        let s = &mut self.irq.sources[i];
        match kind {
            1 | 4 => s.latch = true,
            _ => s.line = kind == 2,
        }
        self.update_wake();
        Ok(irq_id)
    }

    pub fn timer(
        &mut self,
        id: u64,
        generation: u64,
        when: u64,
        vector: u64,
        period: u64,
    ) -> Result<(), i64> {
        self.accepting()?;
        if vector != 31 || (when == 0 && period != 0) {
            return Err(INVALID);
        }
        let c = self.cpu(id, generation)?;
        if !c.configured || c.reset || c.stopped {
            return Err(BUSY);
        }
        c.timer = (when, period);
        Ok(())
    }

    /// Re-evaluate absolute host deadlines. A delayed periodic delivery
    /// coalesces missed expirations and retains the original phase.
    pub fn tick(&mut self, id: u64, generation: u64, now: u64) -> Result<u64, i64> {
        let (when, period) = self.cpu(id, generation)?.timer;
        if when == 0 || now < when {
            return Ok(when);
        }
        self.inject(id, generation, 31, 4, 0)?;
        let next = if period == 0 {
            0
        } else {
            now.checked_add(period - (now - when) % period).unwrap_or(0)
        };
        self.cpus[id as usize].timer.0 = next;
        Ok(next)
    }

    pub fn cpu_info(&self, id: u64) -> Result<(u64, u64, [u64; 8]), i64> {
        if id >= self.plan.count as u64 {
            return Err(RANGE);
        }
        let c = &self.cpus[id as usize];
        let state = if self.state == State::Isolated || c.exit.is_some_and(|e| e.words[3] == 10) {
            5
        } else if c.reset {
            4
        } else if c.executing {
            2
        } else if c.exit.is_some() {
            3
        } else {
            c.configured as u64
        };
        let pending = self
            .irq
            .sources
            .iter()
            .filter(|s| s.route as u64 == id && s.pending())
            .count() as u64;
        Ok((
            state,
            c.generation,
            [
                c.oid,
                self.oid,
                id,
                183,
                0,
                state,
                c.exit.map_or(0, |e| e.words[0]),
                pending,
            ],
        ))
    }
}
