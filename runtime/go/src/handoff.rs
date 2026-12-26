//! Runtime boundary for one serialized, pinned service instance.
//!
//! A service with no live native frame may suspend at an explicit resume
//! dispatch. The collector sees exactly the generated frame layout. Hardware
//! completion uses the pinned record alone, even while Go is stopped.
use crate::Error;
use crate::lifecycle::{Executor, Task, Wait};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Machine {
    pub thread: u64,
    pub principal: u64,
    pub execution: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    machine: Machine,
    sequence: u64,
}

impl Ticket {
    pub fn sequence(self) -> u64 {
        self.sequence
    }
}

struct Pinned {
    ticket: Ticket,
    task: Task,
    wait: Wait,
    completed: bool,
}

/// A single execution permit (P), distinct from a CPU budget. The only
/// access to the service entry is through with_permit or resume. The
/// suspended task's M cannot be borrowed for another service invocation.
pub struct Carrier<'a, S> {
    service: S,
    executor: Executor<'a, 1>,
    pinned: Option<Pinned>,
    sequence: u64,
    stopped: bool,
}

impl<'a, S> Carrier<'a, S> {
    pub fn new(
        service: S,
        pool: &'a mut [[u64; 4]],
        generation: u64,
        resume: u64,
    ) -> Result<Self, Error> {
        if pool.is_empty() {
            return Err(Error::Capacity);
        }
        Ok(Self {
            service,
            executor: Executor::new(pool, generation, resume)?,
            pinned: None,
            sequence: 0,
            stopped: false,
        })
    }

    pub fn with_permit<T>(&mut self, f: impl FnOnce(&mut S) -> T) -> Result<T, Error> {
        if self.stopped || self.pinned.is_some() {
            return Err(Error::State);
        }
        Ok(f(&mut self.service))
    }

    /// The closure runs to its explicit suspension point on the service
    /// stack. The value it returns is either a reported managed root or 0.
    /// Errors before that point do not publish a handoff.
    pub fn suspend(
        &mut self,
        machine: Machine,
        prepare: impl FnOnce(&mut S, Ticket) -> Result<u64, Error>,
    ) -> Result<Ticket, Error> {
        if self.stopped || self.pinned.is_some() {
            return Err(Error::State);
        }
        if machine.thread == 0 || machine.principal == 0 || machine.execution == 0 {
            return Err(Error::Stale);
        }
        let sequence = self.sequence.checked_add(1).ok_or(Error::Capacity)?;
        let ticket = Ticket { machine, sequence };
        let task = self.executor.spawn()?;
        self.executor.enter(task)?;
        let wait = self.executor.prepare(task)?;
        let root = match prepare(&mut self.service, ticket) {
            Ok(root) => root,
            Err(e) => {
                self.executor.abort(task)?;
                self.executor.exit(task)?;
                return Err(e);
            }
        };
        // One frame is reserved for this one task at construction. From
        // here through park no other user of the pool can interleave.
        self.executor.stage(task, root)?;
        self.executor.park(task)?;
        self.sequence = sequence;
        self.pinned = Some(Pinned {
            ticket,
            task,
            wait,
            completed: false,
        });
        Ok(ticket)
    }

    pub fn stop_mutators(&mut self) {
        self.stopped = true;
    }

    pub fn resume_mutators(&mut self) {
        self.stopped = false;
    }

    pub fn roots<'b>(&self, out: &'b mut [u64]) -> Result<&'b [u64], Error> {
        self.executor.roots(out)
    }

    /// This transition is usable by the interrupt side without acquiring
    /// a Go execution permit. No service stack, callback or heap access.
    pub fn complete(&mut self, ticket: Ticket, value: u64) -> Result<(), Error> {
        let active = self.pinned.as_mut().ok_or(Error::Stale)?;
        if active.ticket != ticket || active.completed {
            return Err(Error::Stale);
        }
        if !self.executor.signal(active.wait, value)? {
            return Err(Error::State);
        }
        active.completed = true;
        Ok(())
    }

    pub fn resume<T>(
        &mut self,
        machine: Machine,
        ticket: Ticket,
        dispatch: impl FnOnce(&mut S, u64, u64) -> T,
    ) -> Result<T, Error> {
        let pinned = self.pinned.as_ref().ok_or(Error::Stale)?;
        if pinned.ticket != ticket || ticket.machine != machine {
            return Err(Error::Stale);
        }
        if self.stopped || !pinned.completed {
            return Err(Error::State);
        }
        let task = pinned.task;
        let value = self.executor.enter(task)?.ok_or(Error::State)?;
        let root = self.executor.complete(task)?;
        // The callback now owns any managed parameter. It runs synchronously
        // with the permit held until the service leaves its native stack.
        let result = dispatch(&mut self.service, value, root);
        self.executor.exit(task)?;
        self.pinned = None;
        Ok(result)
    }

    pub fn retire(&mut self) -> Result<u64, Error> {
        if self.pinned.is_some() || self.stopped {
            return Err(Error::State);
        }
        self.executor.retire()?;
        self.stopped = true;
        Ok(self.sequence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const M: Machine = Machine {
        thread: 8,
        principal: 7,
        execution: 1,
    };

    #[test]
    fn hardware_can_complete_during_collection_but_go_cannot_resume() {
        let mut pool = [[0; 4]; 1];
        let mut carrier = Carrier::new(42, &mut pool, 1, 16).unwrap();
        let t = carrier
            .suspend(M, |state, _| {
                *state += 1;
                Ok(0x8000)
            })
            .unwrap();
        carrier.stop_mutators();
        assert_eq!(carrier.roots(&mut [0]).unwrap(), [0x8000]);
        assert!(carrier.with_permit(|_| ()).is_err());
        carrier.complete(t, 9).unwrap();
        assert!(carrier.complete(t, 10).is_err());
        assert!(carrier.resume(M, t, |_, _, _| ()).is_err());
        assert!(carrier.retire().is_err());
        assert_eq!(carrier.roots(&mut [0]).unwrap(), [0x8000]);
        carrier.resume_mutators();
        for other in [
            Machine { thread: 9, ..M },
            Machine { principal: 6, ..M },
            Machine { execution: 2, ..M },
        ] {
            assert_eq!(carrier.resume(other, t, |_, _, _| ()), Err(Error::Stale));
        }
        assert_eq!(
            carrier.resume(M, t, |n, v, r| (*n, v, r)),
            Ok((43, 9, 0x8000))
        );
        assert!(carrier.roots(&mut []).unwrap().is_empty());
        let next = carrier.suspend(M, |_, _| Ok(0)).unwrap();
        assert_eq!(carrier.complete(t, 9), Err(Error::Stale));
        carrier.complete(next, 11).unwrap();
        carrier.resume(M, next, |_, _, _| ()).unwrap();
        assert_eq!(carrier.retire(), Ok(2));
        assert!(carrier.with_permit(|_| ()).is_err());
    }

    #[test]
    fn admission_failure_preserves_the_permit_and_initial_sequence() {
        let mut pool = [[0; 4]; 1];
        let mut carrier = Carrier::new((), &mut pool, 3, 1).unwrap();
        assert_eq!(
            carrier.suspend(M, |_, _| Err(Error::Capacity)),
            Err(Error::Capacity)
        );
        let t = carrier.suspend(M, |_, _| Ok(0)).unwrap();
        assert_eq!(t.sequence(), 1);
        assert!(carrier.with_permit(|_| ()).is_err());
        assert!(carrier.suspend(M, |_, _| Ok(0)).is_err());
        assert!(carrier.resume(M, t, |_, _, _| ()).is_err());
    }
}
