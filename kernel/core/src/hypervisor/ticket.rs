//! VM results are retained alongside the shared CSpace management ticket.
//! The dispatcher stores the record in a protected slot until Finish.
//! It must route VM tickets through this path to deliver both result words.

use super::*;
use crate::cspace::Space;

#[derive(Clone, Copy)]
pub enum Drain {
    Unlink { vm: u64, id: u64 },
    Gate { vm: u64, seq: u64, action: u64 },
    Reset { id: u64, generation: u64 },
}

#[must_use = "retain until the owner has consumed the result"]
pub struct Ticket {
    vm: u64,
    request: Drain,
    subject: u64,
    key: (u64, u64),
    result: Option<(u64, u64)>,
}

impl Vm {
    pub fn submit<const N: usize>(
        &mut self,
        space: &mut Space<N>,
        subject: u64,
        request: Drain,
    ) -> Result<Ticket, i64> {
        let mut key = (0, 0);
        let oid = self.oid;
        let reserve = || {
            key = space.reserve_drain(subject, oid)?;
            Ok(())
        };
        match request {
            Drain::Unlink { vm, id } => self.unlink(vm, id, reserve)?,
            Drain::Gate {
                vm,
                seq,
                action: action @ (3 | 4),
            } => {
                self.admit_gate(vm, seq, action, 0, reserve)?;
            }
            Drain::Gate { .. } => return Err(INVALID),
            Drain::Reset { id, generation } => self.admit_reset(id, generation, reserve)?,
        }
        Ok(Ticket {
            vm: oid,
            request,
            subject,
            key,
            result: None,
        })
    }
}

impl Ticket {
    pub fn id(&self) -> u64 {
        self.key.1
    }

    /// Acknowledge only after the HAL and other participants have proved
    /// the old context drained. AGAIN retains the original reservation.
    pub fn acknowledge<const N: usize>(
        &mut self,
        vm: &mut Vm,
        space: &mut Space<N>,
    ) -> Result<(), i64> {
        if self.vm != vm.oid || self.key.0 != space.identity() || self.result.is_some() {
            return Err(STALE);
        }
        if space.ticket_ready(self.subject, self.id())? {
            return Err(STALE);
        }
        let result = match self.request {
            Drain::Unlink { id, .. } => vm.finish_unlink(id),
            Drain::Gate { seq, .. } => vm
                .finish_gate(seq + 1)
                .map(|(state, seq)| (state as u64, seq)),
            Drain::Reset { id, generation } => vm
                .finish_reset(id, generation)
                .map(|generation| (generation, 0)),
        }
        .map_err(|e| if e == BUSY { AGAIN } else { e })?;
        space.settle_drain(self.subject, self.vm, self.key)?;
        self.result = Some(result);
        Ok(())
    }

    pub fn finish<const N: usize>(
        &self,
        space: &mut Space<N>,
        subject: u64,
        id: u64,
    ) -> Result<(u64, u64), i64> {
        if self.subject != subject || self.key != (space.identity(), id) {
            return Err(STALE);
        }
        let result = self.result.ok_or(AGAIN)?;
        space.finish(subject, id)?;
        Ok(result)
    }
}
