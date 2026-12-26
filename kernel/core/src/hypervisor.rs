//! VM1 root mechanisms (ABI §§23–24). All calls run under the owning root's
//! lock, after capability resolution. HAL and execution facts are trusted
//! kernel inputs, never copied from guest or manager control records.
//! Reserve asynchronous tickets before closing a gate. The owner must send
//! recalls to executing CPUs and deliver pending notifications after commit.

use crate::cspace::{AGAIN, BUSY, EXHAUSTED, STALE};
use crate::invoke::{DENIED, INVALID, RANGE, UNSUPPORTED};

mod domain;
mod invoke;
pub use domain::{Backing, Domain, Launch, Lease, RESERVE_BYTES, Sources, layout};
mod irq;
mod links;
pub use invoke::{Context, Outcome, Permit, required_rights};
mod ticket;
pub use ticket::{Drain, Ticket};
mod memory;
mod loans;
pub use loans::Loan;
mod registers;
mod run;
pub use irq::{Delivery, IrqOp};
pub use memory::{Leaf, PinnedRam};
pub use registers::{RegDesc, RegValue, list_regs, reg_id};
pub use run::{Caller, Exit, Run, Trap};

#[cfg(test)]
mod tests;

const MAX_CPU: usize = 8;
const QUARANTINED: i64 = -21;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u64)]
pub enum State {
    #[default]
    New,
    Preparing,
    Paused,
    Running,
    Pausing,
    Retiring,
    Retired,
    Isolated,
}

/// The common capabilities of the authorized host CPUs, from the HAL.
/// Feature 11 requires control of EL2, VHE, stage 2, virtual GICv3, timers
/// and isolated extension state. A CPU model string is insufficient.
#[derive(Clone, Copy)]
pub struct Host {
    pub features: u64,
    pub cpu_mask: u64,
    pub frequency: u64,
    pub ipa_bits: u8,
}

#[derive(Clone, Copy, Default)]
struct Plan {
    count: usize,
    mask: u64,
    frequency: u64,
    options: u64,
    links: u64,
    trap: (u64, u64),
    limit: u64,
}

impl Plan {
    fn check(host: Host, words: [u64; 10]) -> Result<Self, i64> {
        let [
            profile,
            count,
            intids,
            mask,
            freq,
            options,
            links,
            base,
            len,
            z,
        ] = words;
        if z != 0
            || options & !3 != 0
            || mask == 0
            || (len == 0 && base != 0)
            || (base | len) & 4095 != 0
        {
            return Err(INVALID);
        }
        if !(1..=8).contains(&count) || intids != 256 {
            return Err(RANGE);
        }
        if profile != 1
            || host.features & 0x808 != 0x808
            || (count > 1 && host.features & 1 == 0)
            || mask & !host.cpu_mask != 0
            || !(32..=52).contains(&host.ipa_bits)
            || host.frequency == 0
            || (freq != 0 && freq != host.frequency)
            || (options & 2 != 0 && host.features & 4096 == 0)
        {
            return Err(UNSUPPORTED);
        }
        if (options & 2 == 0 && links != 0) || (options & 2 != 0 && !(1..=32).contains(&links)) {
            return Err(INVALID);
        }
        let limit = 1 << host.ipa_bits;
        let end = base
            .checked_add(len)
            .filter(|&end| end <= limit)
            .ok_or(RANGE)?;
        Ok(Self {
            count: count as usize,
            mask,
            frequency: host.frequency,
            options,
            links,
            trap: (base, end),
            limit,
        })
    }
}

/// Resolved, live same-partition objects. The thread owner holds the global
/// single-binding reservation until reset or retirement finishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub owner: Caller,
    pub notify_oid: u64,
    pub mask: u64,
    pub branch: u64,
}

#[derive(Default)]
pub struct Vm {
    decision: u64,
    budget: u64,
    oid: u64,
    version: u64,
    state: State,
    gate: u64,
    epoch: Option<u64>,
    plan: Plan,
    cpus: [run::Cpu; MAX_CPU],
    irq: irq::Distributor,
    links: links::Links,
}

impl Vm {
    /// Only for an empty F=1 domain 3 root, using its actual boot-local oid.
    pub fn new(oid: u64, map_version: u64) -> Result<Self, i64> {
        if oid == 0 {
            return Err(INVALID);
        }
        Ok(Self {
            oid,
            version: map_version,
            ..Self::default()
        })
    }

    pub fn setup(&mut self, host: Host, words: [u64; 10]) -> Result<(u64, u64), i64> {
        if self.oid == 0 {
            return Err(INVALID);
        }
        if self.state != State::New {
            return Err(BUSY);
        }
        self.plan = Plan::check(host, words)?;
        self.irq.initialize();
        self.state = State::Preparing;
        self.gate = 1;
        Ok((self.oid, self.gate))
    }

    fn accepting(&self) -> Result<(), i64> {
        match self.state {
            State::Preparing | State::Paused | State::Running => Ok(()),
            State::Isolated => Err(QUARANTINED),
            _ => Err(BUSY),
        }
    }

    fn cpu(&mut self, id: u64, generation: u64) -> Result<&mut run::Cpu, i64> {
        if id >= self.plan.count as u64 {
            return Err(RANGE);
        }
        let cpu = &mut self.cpus[id as usize];
        if generation == 0 || cpu.generation != generation {
            return Err(STALE);
        }
        Ok(cpu)
    }

    fn mask(&self, test: impl Fn(&run::Cpu) -> bool) -> u64 {
        self.cpus[..self.plan.count]
            .iter()
            .enumerate()
            .fold(0, |v, (id, cpu)| v | ((test(cpu) as u64) << id))
    }

    pub fn info(&self) -> [u64; 16] {
        let p = self.plan;
        [
            self.oid,
            self.state as u64,
            self.gate,
            self.version,
            self.irq.seq,
            (p.count != 0) as u64,
            p.count as u64,
            if p.count == 0 { 0 } else { 256 },
            p.mask,
            p.frequency,
            p.options,
            p.links,
            self.mask(|c| c.configured),
            self.mask(|c| c.binding.is_some() && !c.revoked),
            self.mask(|c| c.executing),
            self.mask(|c| c.exit.is_some()),
        ]
    }

    /// Check GuestConfig after resolving the root and domain authority to
    /// this VM. Reconfiguration retains both the slot and its object identity.
    pub fn configure(&mut self, oid: u64, config: [u64; 12]) -> Result<u64, i64> {
        self.accepting()?;
        let [
            root,
            auth,
            id,
            machine,
            model,
            entry,
            sp,
            x0,
            x1,
            irq_limit,
            flags,
            z,
        ] = config;
        if oid == 0
            || root == 0
            || auth == 0
            || flags | z != 0
            || entry & 3 != 0
            || sp & 15 != 0
            || irq_limit != 256
        {
            return Err(INVALID);
        }
        if machine != 183 || model != 0 {
            return Err(UNSUPPORTED);
        }
        if id >= self.plan.count as u64 || entry >= self.plan.limit || sp > self.plan.limit {
            return Err(RANGE);
        }
        if self
            .cpus
            .iter()
            .enumerate()
            .any(|(i, c)| i != id as usize && c.oid == oid)
        {
            return Err(BUSY);
        }
        let c = &mut self.cpus[id as usize];
        if c.configured || c.reset || (c.oid != 0 && c.oid != oid) {
            return Err(BUSY);
        }
        c.oid = oid;
        c.generation = c.generation.max(1);
        c.configured = true;
        c.wake_seq = 1;
        c.pc = entry;
        c.sp = sp;
        c.regs[..2].copy_from_slice(&[x0, x1]);
        Ok(c.generation)
    }

    pub fn bind(&mut self, id: u64, generation: u64, binding: Binding) -> Result<u64, i64> {
        self.accepting()?;
        if !binding.mask.is_power_of_two()
            || binding.notify_oid == 0
            || binding.branch == 0
            || binding.owner.thread == 0
            || binding.owner.direct
        {
            return Err(DENIED);
        }
        if self.cpus.iter().any(|c| {
            c.binding
                .is_some_and(|b| b.owner.thread == binding.owner.thread)
        }) {
            return Err(BUSY);
        }
        let c = self.cpu(id, generation)?;
        if !c.configured || c.binding.is_some() || c.reset || c.stopped {
            return Err(BUSY);
        }
        c.binding = Some(binding);
        Ok(c.wake_seq)
    }

    /// Actions 3 and 4 only start a transition. Call finish_gate after
    /// restoring all host contexts and draining the relevant operations.
    pub fn gate(
        &mut self,
        vm: u64,
        seq: u64,
        action: u64,
        counter: u64,
    ) -> Result<(State, u64), i64> {
        self.admit_gate(vm, seq, action, counter, || Ok(()))
    }

    fn admit_gate(
        &mut self,
        vm: u64,
        seq: u64,
        action: u64,
        counter: u64,
        reserve: impl FnOnce() -> Result<(), i64>,
    ) -> Result<(State, u64), i64> {
        if vm != self.oid || seq != self.gate {
            return Err(STALE);
        }
        let next = match (self.state, action) {
            (State::Preparing, 1) | (State::Paused, 2) => {
                if self.mask(|c| !c.configured || c.binding.is_none() || c.reset || c.stopped) != 0
                {
                    return Err(BUSY);
                }
                if action == 1 {
                    State::Paused
                } else {
                    State::Running
                }
            }
            (State::Running, 3) => State::Pausing,
            (State::Paused | State::Preparing, 4) if self.links.empty() => State::Retiring,
            (_, 1..=4) => return Err(BUSY),
            _ => return Err(INVALID),
        };
        self.gate
            .checked_add(if action >= 3 { 2 } else { 1 })
            .ok_or(EXHAUSTED)?;
        reserve()?;
        if next == State::Running {
            for cpu in &mut self.cpus[..self.plan.count] {
                cpu.resume();
            }
            self.epoch.get_or_insert(counter);
        }
        self.state = next;
        self.gate += 1;
        if action >= 3 {
            for cpu in &mut self.cpus[..self.plan.count] {
                cpu.event(4);
                if action == 4 {
                    cpu.exit = None;
                }
            }
        }
        Ok((next, self.gate))
    }

    pub fn finish_gate(&mut self, seq: u64) -> Result<(State, u64), i64> {
        if self.gate != seq {
            return Err(STALE);
        }
        if self.mask(|c| c.executing || c.reset) != 0 {
            return Err(BUSY);
        }
        self.state = match self.state {
            State::Pausing => State::Paused,
            State::Retiring => {
                self.cpus.fill(run::Cpu::default());
                State::Retired
            }
            _ => return Err(BUSY),
        };
        self.gate += 1;
        Ok((self.state, self.gate))
    }
}
