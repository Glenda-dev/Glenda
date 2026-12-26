//! VCPU entry intent, saved state and single-use continuation.

use super::*;

/// Trusted active thread identity, including temporary direct-call state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caller {
    pub thread: u64,
    pub principal: u64,
    pub exec_gen: u64,
    pub direct: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub caller: Caller,
    pub id: u64,
    pub generation: u64,
}

/// Only the HAL supplies a decoded trap after restoring the host.
/// For MMIO, X31 is the zero register, and W writes zero the upper word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trap {
    Fault {
        gpa: u64,
        access: u64,
    },
    Load {
        gpa: u64,
        width: u64,
        reg: u8,
        signed: bool,
        word: bool,
    },
    Store {
        gpa: u64,
        width: u64,
        value: u64,
    },
    Hvc,
    Wait {
        event: bool,
    },
    Kick,
    Budget,
    Deadline,
    Exception {
        address: Option<u64>,
    },
    Isolation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    pub words: [u64; 16],
    pub(super) trap: Trap,
}

#[derive(Clone, Default)]
pub(super) struct Cpu {
    pub oid: u64,
    pub configured: bool,
    pub stopped: bool,
    pub reset: bool,
    pub executing: bool,
    pub binding: Option<Binding>,
    pub revoked: bool,
    pub generation: u64,
    pub exit: Option<Exit>,
    pub regs: [u64; 31],
    pub system: registers::System,
    pub validated: bool,
    pub pc: u64,
    pub sp: u64,
    pub wake_seq: u64,
    pub causes: u64,
    pub irq_id: u64,
    pub timer: (u64, u64),
    waiting: bool,
    notify: bool,
    kick: bool,
    last_exit: u64,
    intent_gate: u64,
    intent_version: u64,
}

impl Cpu {
    pub(super) fn check(&self, caller: Caller) -> Result<(), i64> {
        if self.binding.is_none_or(|b| b.owner != caller) || caller.direct {
            return Err(DENIED);
        }
        if self.revoked {
            return Err(crate::cspace::REVOKED);
        }
        if self.reset {
            return Err(BUSY);
        }
        Ok(())
    }
    pub fn resume(&mut self) {
        if !self.kick {
            self.causes &= !4
        }
    }
    pub fn event(&mut self, cause: u64) {
        self.causes |= cause;
        if let Some(next) = self.wake_seq.checked_add(1) {
            self.wake_seq = next
        } else {
            self.stopped = true;
            self.causes |= 8
        }
        self.notify |= self.waiting;
        self.waiting = false;
    }
    fn pending(&self, id: u64) -> Result<Exit, i64> {
        self.exit.filter(|e| e.words[0] == id).ok_or(STALE)
    }
}

impl Vm {
    fn runner(&mut self, run: Run) -> Result<&mut Cpu, i64> {
        if !matches!(
            self.state,
            State::Preparing | State::Paused | State::Running | State::Pausing
        ) {
            return Err(BUSY);
        }
        let c = self.cpu(run.id, run.generation)?;
        c.check(run.caller)?;
        Ok(c)
    }

    /// The scheduler holds a live decision throughout entry. Publish before
    /// dropping the root lock. An existing exit is read via read_exit only.
    pub fn begin_run(&mut self, run: Run, host_cpu: u64, version: u64) -> Result<(), i64> {
        if self.state != State::Running {
            return Err(BUSY);
        }
        if host_cpu >= 64 || 1 << host_cpu & self.plan.mask == 0 {
            return Err(DENIED);
        }
        if self.version != version {
            return Err(STALE);
        }
        let gate = self.gate;
        let limit = self.plan.limit;
        let c = self.runner(run)?;
        if c.executing || c.exit.is_some() || c.stopped {
            return Err(BUSY);
        }
        if !c.validated && !c.ready(limit) {
            return Err(INVALID);
        }
        c.last_exit.checked_add(1).ok_or(EXHAUSTED)?;
        c.validated = true;
        c.executing = true;
        c.intent_gate = gate;
        c.intent_version = version;
        Ok(())
    }

    /// Last check under the root lock with the HAL recall path armed.
    /// Some(exit) means a queued Kick completed without hardware entry.
    pub fn recheck(&mut self, run: Run) -> Result<Option<Exit>, i64> {
        let (gate, version, state) = (self.gate, self.version, self.state);
        let c = self.cpu(run.id, run.generation)?;
        if !c.executing {
            return Err(BUSY);
        }
        if c.binding.is_none_or(|b| b.owner != run.caller) {
            return Err(DENIED);
        }
        if state != State::Running
            || c.intent_gate != gate
            || c.intent_version != version
            || c.reset
            || c.stopped
        {
            c.executing = false;
            return Err(BUSY);
        }
        if c.kick {
            let pc = c.pc;
            return self.leave(run, pc, 0, Trap::Kick, 0).map(Some);
        }
        Ok(None)
    }

    /// Called on failed hardware entry only after the host is restored.
    pub fn cancel_run(&mut self, run: Run) -> Result<(), i64> {
        let c = self.cpu(run.id, run.generation)?;
        if !c.executing || c.binding.is_none_or(|b| b.owner != run.caller) {
            return Err(STALE);
        }
        c.executing = false;
        Ok(())
    }

    /// Resume position selected by completion, available only to the HAL
    /// during a live, verified entry.
    pub fn guest_pc(&mut self, run: Run) -> Result<u64, i64> {
        let c = self.cpu(run.id, run.generation)?;
        if !c.executing || c.binding.is_none_or(|b| b.owner != run.caller) {
            return Err(STALE);
        }
        Ok(c.pc)
    }

    /// HAL owns this view from entry through host restoration.
    pub fn guest_regs(&mut self, run: Run) -> Result<&mut [u64; 31], i64> {
        let c = self.cpu(run.id, run.generation)?;
        if !c.executing || c.binding.is_none_or(|b| b.owner != run.caller) {
            return Err(STALE);
        }
        Ok(&mut c.regs)
    }

    pub fn leave(
        &mut self,
        run: Run,
        pc: u64,
        syndrome: u64,
        trap: Trap,
        spent_ns: u64,
    ) -> Result<Exit, i64> {
        let (base, end) = self.plan.trap;
        let version = self.version;
        let c = self.cpu(run.id, run.generation)?;
        if !c.executing || c.binding.is_none_or(|b| b.owner != run.caller) {
            return Err(STALE);
        }
        c.executing = false;
        if c.reset || c.stopped {
            return Err(BUSY);
        }
        c.pc = pc;
        c.last_exit += 1;
        let mut w = [
            c.last_exit,
            c.generation,
            run.id,
            9,
            pc,
            0,
            0,
            0,
            0,
            0,
            syndrome,
            0,
            version,
            spent_ns,
            0,
            0,
        ];
        let next = pc.checked_add(4).filter(|p| p & 3 == 0);
        let scalar = |gpa: u64, width: u64| {
            matches!(width, 1 | 2 | 4 | 8)
                && gpa >= base
                && gpa.checked_add(width).is_some_and(|e| e <= end)
        };
        match trap {
            Trap::Fault { gpa, access }
                if !(base..end).contains(&gpa) && matches!(access, 32 | 64 | 128) =>
            {
                w[3] = 1;
                w[6] = gpa;
                w[7] = access;
                w[14] = 2;
            }
            Trap::Load {
                gpa,
                width,
                reg,
                word,
                ..
            } if scalar(gpa, width) && reg <= 31 && (!word || width <= 4) && next.is_some() => {
                w[3] = 2;
                w[6] = gpa;
                w[7] = 32;
                w[8] = width;
                w[14] = 3;
            }
            Trap::Store { gpa, width, value } if scalar(gpa, width) && next.is_some() => {
                w[3] = 3;
                w[6] = gpa;
                w[7] = 64;
                w[8] = width;
                w[9] = value & (u64::MAX >> (64 - width * 8));
                w[14] = 7;
            }
            Trap::Hvc if next.is_some() => {
                w[3] = 4;
                w[11] = c.regs[0] as u32 as u64;
                w[14] = 1;
            }
            Trap::Wait { event } if next.is_some() => {
                w[3] = 5;
                w[11] = event as u64;
                w[14] = 1;
                if event {
                    c.event(16)
                }
            }
            Trap::Kick => {
                w[3] = 6;
                c.kick = false;
            }
            Trap::Budget => w[3] = 7,
            Trap::Deadline => w[3] = 8,
            Trap::Exception { address } => w[11] = address.unwrap_or(0),
            Trap::Isolation => {
                w[3] = 10;
                c.stopped = true;
                c.event(8);
            }
            _ => {}
        }
        if w[14] & 1 != 0 {
            w[5] = next.unwrap_or(0)
        }
        let exit = Exit { words: w, trap };
        c.exit = Some(exit);
        Ok(exit)
    }

    pub fn read_exit(&mut self, run: Run, exit_id: u64) -> Result<Exit, i64> {
        self.runner(run)?.pending(exit_id)
    }

    pub fn complete(
        &mut self,
        run: Run,
        exit_id: u64,
        action: u64,
        value: u64,
        version: u64,
    ) -> Result<(), i64> {
        let current_version = self.version;
        let running = self.state == State::Running;
        let c = self.runner(run)?;
        if current_version != version {
            return Err(STALE);
        }
        let exit = c.pending(exit_id)?;
        let w = exit.words;
        match (w[3], action) {
            (_, 3) => c.stopped = true,
            (1 | 6..=9, 0) => {}
            (2, 1) => {
                let Trap::Load {
                    reg,
                    width,
                    signed,
                    word,
                    ..
                } = exit.trap
                else {
                    return Err(INVALID);
                };
                let shift = 64 - width * 8;
                let result = if signed {
                    ((value << shift) as i64 >> shift) as u64
                } else {
                    value << shift >> shift
                };
                if reg < 31 {
                    c.regs[reg as usize] = if word { result as u32 as u64 } else { result }
                }
                c.pc = w[5];
            }
            (3, 2) | (5, 0) => c.pc = w[5],
            (4, 2) => {
                c.regs[0] = value;
                c.pc = w[5];
            }
            _ => return Err(INVALID),
        }
        c.exit = None;
        c.waiting = false;
        c.causes &= !16;
        if running && !c.kick {
            c.causes &= !4
        }
        Ok(())
    }

    pub fn kick(&mut self, id: u64, generation: u64) -> Result<(), i64> {
        self.accepting()?;
        let c = self.cpu(id, generation)?;
        if !c.configured || c.reset || c.stopped {
            return Err(BUSY);
        }
        c.kick = true;
        c.event(4);
        Ok(())
    }

    pub fn wake(
        &mut self,
        run: Run,
        exit_id: u64,
        observed: u64,
        action: u64,
    ) -> Result<(u64, u64), i64> {
        let c = self.runner(run)?;
        if c.pending(exit_id)?.words[3] != 5 {
            return Err(INVALID);
        }
        match (action, observed) {
            (0, 0) => {}
            (1, 1..) => c.waiting = c.wake_seq == observed && c.causes == 0,
            (2, 0) => c.waiting = false,
            _ => return Err(INVALID),
        }
        Ok((c.wake_seq, c.causes))
    }

    pub(super) fn notice(&self, id: u64) -> Option<Binding> {
        let c = self.cpus.get(usize::try_from(id).ok()?)?;
        if c.notify { c.binding } else { None }
    }

    /// Consume only after reserving delivery to the bound notification.
    pub fn take_notice(&mut self, id: u64) -> Option<Binding> {
        let c = self.cpus.get_mut(usize::try_from(id).ok()?)?;
        if !c.notify {
            return None;
        }
        c.notify = false;
        c.binding
    }

    /// The capability owner signals loss of the registered thread or
    /// source branch under the root lock. The returned mask must be
    /// recalled. Preserve the old identity for HAL restoration only. No
    /// manager may finish the old runner's outstanding exit.
    pub fn revoke_runner(&mut self, branch: u64) -> u64 {
        let mut recall = 0;
        for (id, cpu) in self.cpus[..self.plan.count].iter_mut().enumerate() {
            if !cpu.revoked && cpu.binding.is_some_and(|b| b.branch == branch) {
                cpu.stopped = true;
                cpu.revoked = true;
                cpu.event(8);
                cpu.timer = (0, 0);
                if cpu.executing {
                    recall |= 1 << id;
                }
            }
        }
        recall
    }

    pub fn reset(&mut self, id: u64, generation: u64) -> Result<(), i64> {
        self.admit_reset(id, generation, || Ok(()))
    }

    pub(super) fn admit_reset(
        &mut self,
        id: u64,
        generation: u64,
        reserve: impl FnOnce() -> Result<(), i64>,
    ) -> Result<(), i64> {
        if !matches!(self.state, State::Paused | State::Running) {
            return Err(BUSY);
        }
        let c = self.cpu(id, generation)?;
        if c.reset || !c.configured {
            return Err(BUSY);
        }
        generation.checked_add(1).ok_or(EXHAUSTED)?;
        reserve()?;
        c.reset = true;
        c.event(8);
        Ok(())
    }

    /// HAL must reclaim the old timer, LR and extension context first.
    pub fn finish_reset(&mut self, id: u64, generation: u64) -> Result<u64, i64> {
        let c = self.cpu(id, generation)?;
        if !c.reset || c.executing {
            return Err(BUSY);
        }
        self.irq.reset(id as usize)?;
        let c = &mut self.cpus[id as usize];
        *c = Cpu {
            oid: c.oid,
            generation: generation + 1,
            last_exit: c.last_exit,
            ..Cpu::default()
        };
        Ok(c.generation)
    }
}
