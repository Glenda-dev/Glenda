//! Reserve a terminal result before closing admission. After revocation,
//! finish a pending stop before progressing to mandatory detachment.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Ticket {
    owner: u64,
    reservation: (u64, u64),
    requested: Drain,
    current: Drain,
}

impl<const F: usize, const W: usize> Group<F, W> {
    pub(super) fn submit<const N: usize>(
        &mut self,
        s: &mut Space<N>,
        owner: u64,
        op: u32,
        hw: &mut impl Hardware,
    ) -> Result<Reply> {
        let requested = match op {
            0x432 => Drain::Stop,
            0x433 => Drain::Detach,
            0x434 if self.features & RESET != 0 => Drain::Reset,
            _ => return Err(UNSUPPORTED),
        };
        let key = self.binding.ok_or(STALE)?.key;
        let reservation = s.reserve_drain(owner, self.oid)?;
        self.ticket = Some(Ticket {
            owner,
            reservation,
            requested,
            current: requested,
        });
        if hw.block(key).is_err() {
            self.quarantine(hw);
        }
        Ok(Reply(-16, reservation.1, 0))
    }

    fn retire<const N: usize>(&mut self, s: &mut Space<N>, b: Binding) -> Result<()> {
        self.faults.retire();
        b.release(s)?;
        self.binding = None;
        self.running = false;
        self.blocked = false;
        self.retiring = false;
        Ok(())
    }

    /// Poll an accepted operation once. A quarantined completion retains
    /// all protecting leases, even after the submitter consumes the ticket.
    pub fn progress<const N: usize>(
        &mut self,
        s: &mut Space<N>,
        hw: &mut impl Hardware,
    ) -> Result<()> {
        let t = self.ticket.ok_or(STALE)?;
        if s.identity() != t.reservation.0 || s.ticket_ready(t.owner, t.reservation.1)? {
            return Err(STALE);
        }
        let b = self.binding.ok_or(STALE)?;
        let revoked = self.removed || b.live(s).is_err();
        let result = if self.isolated {
            Reply::error(QUARANTINED)
        } else {
            match hw.drain(b.key, t.current) {
                Err(AGAIN) => return Err(AGAIN),
                Err(_) => Reply::error(self.quarantine(hw)),
                Ok(()) => {
                    self.running = false;
                    if t.current == Drain::Stop && revoked {
                        self.ticket = Some(Ticket {
                            current: Drain::Detach,
                            ..t
                        });
                        return Err(AGAIN);
                    }
                    if t.current != Drain::Stop {
                        self.retire(s, b)?;
                    }
                    if revoked && t.requested != Drain::Detach {
                        Reply::error(REVOKED)
                    } else {
                        Reply(0, 0, 0)
                    }
                }
            }
        };
        s.settle_result(t.owner, self.oid, t.reservation, result)?;
        self.ticket = None;
        Ok(())
    }

    /// Trusted forced drain for revocation, physical removal, or a mapping
    /// retirement. The owner must withhold reuse until this returns Ok.
    /// Removal is permanent. A mapping withdrawal retires only this binding.
    pub fn reap<const N: usize>(
        &mut self,
        s: &mut Space<N>,
        removed: bool,
        hw: &mut impl Hardware,
    ) -> Result<()> {
        if self.binding.is_some_and(|b| b.instance != s.identity()) {
            return Err(STALE);
        }
        self.removed |= removed;
        if self.ticket.is_some() {
            self.progress(s, hw)?;
        }
        let Some(b) = self.binding else { return Ok(()) };
        if self.isolated {
            return Err(QUARANTINED);
        }
        self.blocked = true;
        self.retiring = true;
        if hw.block(b.key).is_err() {
            return Err(self.quarantine(hw));
        }
        match hw.drain(b.key, Drain::Detach) {
            Ok(()) => self.retire(s, b),
            Err(AGAIN) => Err(AGAIN),
            Err(_) => Err(self.quarantine(hw)),
        }
    }
}
