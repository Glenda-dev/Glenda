//! Reserve before masking. Retain both leases until the HAL has drained
//! the old route. Once settled the result lives solely in the caller's
//! protected CSpace and can outlive this source.
use super::*;

#[derive(Clone, Copy)]
enum Operation {
    Mask,
    Route { cpu: u64, next: u64 },
    Unbind,
}

#[derive(Clone, Copy)]
pub(super) struct Ticket {
    owner: u64,
    key: (u64, u64),
    op: Operation,
}

impl Source {
    pub(super) fn submit<const N: usize>(
        &mut self,
        s: &mut Space<N>,
        owner: u64,
        op: u32,
        cpu: u64,
        hw: &mut impl Hardware,
    ) -> Result<Reply> {
        let op = match op {
            0x423 => Operation::Mask,
            0x424 if hw.online(cpu) => Operation::Route {
                cpu,
                next: generation()?,
            },
            0x424 => return Err(UNSUPPORTED),
            0x425 => Operation::Unbind,
            _ => return Err(NO_METHOD),
        };
        let b = self.binding.as_mut().ok_or(STALE)?;
        let key = s.reserve_drain(owner, self.oid)?;
        if hw.mask(self.id, b.token).is_err() {
            self.isolated = true
        }
        b.masked = true;
        self.ticket = Some(Ticket { owner, key, op });
        Ok(Reply(-16, key.1, 0))
    }

    /// Poll one admitted drain. No spin or software-only acknowledgement.
    pub fn progress<const N: usize>(
        &mut self,
        s: &mut Space<N>,
        hw: &mut impl Hardware,
    ) -> Result<()> {
        let ticket = self.ticket.ok_or(STALE)?;
        if s.identity() != ticket.key.0 || s.ticket_ready(ticket.owner, ticket.key.1)? {
            return Err(STALE);
        }
        let result = match self.advance(s, ticket.op, hw) {
            Ok(reply) => reply,
            Err(AGAIN) => return Err(AGAIN),
            Err(e) => Reply::error(e),
        };
        s.settle_result(ticket.owner, self.oid, ticket.key, result)?;
        self.ticket = None;
        Ok(())
    }

    fn advance<const N: usize>(
        &mut self,
        s: &mut Space<N>,
        op: Operation,
        hw: &mut impl Hardware,
    ) -> Result<Reply> {
        let b = self.binding.ok_or(STALE)?;
        if self.isolated {
            return Err(QUARANTINED);
        }
        match hw.drain(self.id, b.token) {
            Err(AGAIN) => return Err(AGAIN),
            Err(_) => {
                self.isolated = true;
                return Err(QUARANTINED);
            }
            Ok(()) => {}
        }
        // Revocation never lets a pending migration open a new route.
        if self.removed || b.live(s).is_err() || matches!(op, Operation::Unbind) {
            match hw.unbind(self.id, b.token) {
                Ok(()) => {
                    b.release(s)?;
                    self.binding = None;
                    return if matches!(op, Operation::Unbind) {
                        Ok(Reply(0, 0, 0))
                    } else {
                        Err(REVOKED)
                    };
                }
                Err(AGAIN) => return Err(AGAIN),
                Err(_) => {
                    self.isolated = true;
                    return Err(QUARANTINED);
                }
            }
        }
        let Operation::Route { cpu, next } = op else {
            return Ok(Reply(0, b.seq, u64::from(b.pending)));
        };
        if !hw.online(cpu) {
            return Err(UNSUPPORTED);
        }
        match hw.route(self.id, b.token, next, cpu) {
            Ok(()) => {
                self.binding.as_mut().ok_or(STALE)?.token = next;
                Ok(Reply(0, next, b.seq))
            }
            Err(UNSUPPORTED) => Err(UNSUPPORTED),
            Err(_) => {
                self.isolated = true;
                Err(QUARANTINED)
            }
        }
    }

    /// Drive cleanup after Revoke, Restrict, Close or trusted device removal.
    /// No additional user ticket or original handle is needed. A previously
    /// accepted operation is settled before the old leases are released.
    pub fn reap<const N: usize>(
        &mut self,
        s: &mut Space<N>,
        removed: bool,
        hw: &mut impl Hardware,
    ) -> Result<()> {
        if let Some(b) = self.binding
            && b.instance != s.identity()
        {
            return Err(STALE);
        }
        self.removed |= removed;
        let Some(b) = self.binding.as_mut() else {
            return Ok(());
        };
        if !self.removed && b.live(s).is_ok() {
            return Err(BUSY);
        }
        if self.ticket.is_some() {
            return self.progress(s, hw);
        }
        if self.isolated {
            return Err(QUARANTINED);
        }
        b.masked = true;
        if hw.mask(self.id, b.token).is_err() {
            self.isolated = true;
            return Err(QUARANTINED);
        }
        self.advance(s, Operation::Unbind, hw).map(|_| ())
    }
}
