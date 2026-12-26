//! §24.3. The VM lock covers matching, a checked Notification commit,
//! and advancing the trapped PC. No link pointer escapes that lock.
use super::*;
use crate::cspace::{NO_RESOURCE, REVOKED, Space};
use crate::invoke::WRONG_TYPE;
use crate::ipc::Notification;

#[derive(Clone, Copy)]
enum Endpoint {
    Bell {
        mask: u64,
        gpa: u64,
        width: u64,
        value: u64,
    },
    Line {
        producer: Caller,
        intid: u32,
    },
}
#[derive(Clone, Copy)]
struct Link {
    id: u64,
    generation: u64,
    space: u64,
    control: u64,
    control_branch: u64,
    peer: u64,
    branch: u64,
    oid: u64,
    endpoint: Endpoint,
    closing: bool,
}
impl Link {
    fn live<const N: usize>(&self, s: &Space<N>) -> Result<(), i64> {
        if self.space != s.identity()
            || !s
                .lookup(self.control)
                .is_ok_and(|v| v.branch == self.control_branch)
            || !s
                .lookup(self.peer)
                .is_ok_and(|v| v.oid == self.oid && v.branch == self.branch)
        {
            return Err(REVOKED);
        }
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Links {
    serial: u64,
    slots: [Option<Link>; 32],
}
impl Links {
    pub(super) fn empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }
    pub(super) fn exclusive(&self, intid: u32) -> bool {
        intid >= 32
            && self
                .slots
                .iter()
                .flatten()
                .any(|x| matches!(x.endpoint,Endpoint::Line{intid:i,..} if i==intid))
    }
    fn find(&self, id: u64) -> Result<usize, i64> {
        self.slots
            .iter()
            .position(|x| x.is_some_and(|l| l.id == id))
            .ok_or(STALE)
    }
}
impl Vm {
    pub(super) fn link<const N: usize>(
        &mut self,
        space: &mut Space<N>,
        control: u64,
        vm: u64,
        w: [u64; 10],
        grant: Binding,
    ) -> Result<u64, i64> {
        if self.plan.links == 0 {
            return Err(UNSUPPORTED);
        }
        if vm != self.oid {
            return Err(STALE);
        }
        if !matches!(self.state, State::Preparing | State::Paused) {
            return Err(BUSY);
        }
        let [
            kind,
            generation,
            peer,
            mask,
            gpa,
            width,
            value,
            line,
            flags,
            z,
        ] = w;
        if generation == 0 || flags | z != 0 {
            return Err(INVALID);
        }
        let v = space.lookup(peer)?;
        if v.branch != grant.branch {
            return Err(DENIED);
        }
        let endpoint = match kind {
            1 => {
                if v.ty != 7 {
                    return Err(WRONG_TYPE);
                }
                if v.rights & 4096 == 0 || v.oid != grant.notify_oid || mask != grant.mask {
                    return Err(DENIED);
                }
                if !mask.is_power_of_two()
                    || !matches!(width, 1 | 2 | 4 | 8)
                    || gpa % width != 0
                    || (width < 8 && value >> (width * 8) != 0)
                    || line != 0
                {
                    return Err(INVALID);
                }
                let end = gpa.checked_add(width).ok_or(RANGE)?;
                if gpa < self.plan.trap.0 || end > self.plan.trap.1 {
                    return Err(RANGE);
                }
                for entry in self.links.slots.iter().flatten() {
                    if let Endpoint::Bell {
                        gpa: a,
                        width: n,
                        value: b,
                        mask: m,
                    } = entry.endpoint
                    {
                        if (v.oid == entry.oid && mask == m)
                            || (gpa < a + n && a < end && (gpa != a || width != n || value == b))
                        {
                            return Err(BUSY);
                        }
                    }
                }
                Endpoint::Bell {
                    mask,
                    gpa,
                    width,
                    value,
                }
            }
            2 => {
                if v.ty != 5 {
                    return Err(WRONG_TYPE);
                }
                let producer = grant.owner;
                if v.rights & 0x8001 != 0x8001
                    || producer.thread != v.oid
                    || producer.principal == 0
                    || producer.exec_gen == 0
                    || producer.direct
                {
                    return Err(DENIED);
                }
                if mask | gpa | width | value != 0 {
                    return Err(INVALID);
                }
                if !(32..=255).contains(&line) {
                    return Err(RANGE);
                }
                let intid = line as u32;
                if self.links.exclusive(intid) || !self.irq.line_idle(intid) {
                    return Err(BUSY);
                }
                Endpoint::Line { producer, intid }
            }
            _ => return Err(INVALID),
        };
        let slot = self.links.slots[..self.plan.links as usize]
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(NO_RESOURCE)?;
        let id = self.links.serial.checked_add(1).ok_or(EXHAUSTED)?;
        *slot = Some(Link {
            id,
            generation,
            endpoint,
            peer,
            control,
            control_branch: space.lookup(control)?.branch,
            space: space.ensure_instance()?,
            branch: v.branch,
            oid: v.oid,
            closing: false,
        });
        self.links.serial = id;
        Ok(id)
    }
    pub(super) fn line<const N: usize>(
        &mut self,
        s: &Space<N>,
        caller: Caller,
        args: [u64; 4],
    ) -> Result<u64, i64> {
        let [vm, id, generation, level] = args;
        if self.plan.links == 0 {
            return Err(UNSUPPORTED);
        }
        if vm != self.oid {
            return Err(STALE);
        }
        if level > 1 {
            return Err(INVALID);
        }
        self.accepting()?;
        let l = self.links.slots[self.links.find(id)?].ok_or(STALE)?;
        if l.closing || generation != l.generation {
            return Err(STALE);
        }
        let Endpoint::Line { producer, intid } = l.endpoint else {
            return Err(INVALID);
        };
        if caller != producer || caller.direct {
            return Err(DENIED);
        }
        l.live(s)?;
        self.commit_line(intid, level != 0)
    }
    pub(super) fn unlink(
        &mut self,
        vm: u64,
        id: u64,
        reserve: impl FnOnce() -> Result<(), i64>,
    ) -> Result<(), i64> {
        if self.plan.links == 0 {
            return Err(UNSUPPORTED);
        }
        if vm != self.oid {
            return Err(STALE);
        }
        self.accepting()?;
        let i = self.links.find(id)?;
        let l = self.links.slots[i].as_mut().ok_or(STALE)?;
        if l.closing {
            return Err(BUSY);
        }
        // A raised line still needs its actual producer to lower it.
        if let Endpoint::Line { intid, .. } = l.endpoint
            && self.irq.line_high(intid)
        {
            return Err(BUSY);
        }
        reserve()?;
        l.closing = true;
        Ok(())
    }
    pub(super) fn finish_unlink(&mut self, id: u64) -> Result<(u64, u64), i64> {
        let i = self.links.find(id)?;
        let l = self.links.slots[i].ok_or(STALE)?;
        if !l.closing {
            return Err(STALE);
        }
        if let Endpoint::Line { intid, .. } = l.endpoint
            && !self.irq.line_idle(intid)
        {
            return Err(BUSY);
        }
        self.links.slots[i] = None;
        Ok((0, 0))
    }
    /// The receiving endpoint retains its bit even if host preemption follows.
    /// A committed store has no exit ID and cannot be handed to 0906.
    pub fn doorbell<const N: usize, const W: usize>(
        &mut self,
        space: &Space<N>,
        target: &mut Notification<W>,
        run: Run,
        pc: u64,
        trap: Trap,
    ) -> Result<bool, i64> {
        let Trap::Store { gpa, width, value } = trap else {
            return Ok(false);
        };
        if self.state != State::Running || self.plan.links == 0 {
            return Ok(false);
        }
        let Some(l)=self.links.slots.iter().flatten().find(|x|!x.closing && matches!(x.endpoint,Endpoint::Bell{gpa:a,width:n,value:b,..} if (a,n,b)==(gpa,width,value))).copied() else{return Ok(false)};
        let Endpoint::Bell { mask, .. } = l.endpoint else {
            return Err(INVALID);
        };
        l.live(space)?;
        let next = pc.checked_add(4).filter(|x| x & 3 == 0).ok_or(RANGE)?;
        let c = self.cpu(run.id, run.generation)?;
        c.check(run.caller)?;
        if !c.executing || c.exit.is_some() || c.stopped {
            return Err(BUSY);
        }
        target.signal(space, l.peer, mask, mask)?;
        c.pc = next;
        // The current permit remains live. The HAL retains its original deadline.
        Ok(true)
    }
}
