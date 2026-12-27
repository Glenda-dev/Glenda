//! Cross-CPU ownership transfer. A transport must move the private object,
//! not copy register words from the policy window. Neither endpoint holds
//! the other CPU's lock and only the source owns the management ticket.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Destination {
    cpu: u32,
    epoch: u64,
    sched_oid: u64,
}

struct Transfer {
    source: Destination,
    destination: Destination,
    slot: usize,
    oid: u64,
    seq: u64,
    exec_gen: u64,
    wakes: u64,
    drain: Drain,
    leases: [u64; 2],
    original: State,
}
#[must_use]
pub struct Handoff<'a> {
    transfer: Transfer,
    thread: Thread<'a>,
}
#[must_use]
pub struct Receipt {
    transfer: Transfer,
    seq: u64,
}
#[must_use]
pub struct Rejected<'a> {
    handoff: Handoff<'a>,
    reason: i64,
}

impl Handoff<'_> {
    pub fn ticket(&self) -> u64 {
        self.transfer.drain.key.1
    }
    pub fn oid(&self) -> u64 {
        self.transfer.oid
    }
}

impl<'a, const N: usize, const T: usize, const B: usize> Cpu<'a, N, T, B> {
    pub fn destination(&self) -> Destination {
        Destination {
            cpu: self.id,
            epoch: self.cpu_epoch,
            sched_oid: self.oid,
        }
    }
    /// ABI 0524. Only stopped or ready objects without permits can leave. The
    /// source has already saved registers, retired translations and charged
    /// execution before that state became visible. Reserve a return slot
    /// and event until the target accepts or proves it did not run the task.
    pub fn export<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        thread_h: u64,
        seq: u64,
        sched_h: u64,
        dst: Destination,
        now: u64,
    ) -> Result<Handoff<'a>> {
        self.runnable()?;
        self.authorize(c)?;
        let oid = right(c.space, thread_h, 5, RUN)?;
        if right(c.space, sched_h, 4, SCHED)? != dst.sched_oid || dst.cpu == self.id {
            return Err(DENIED);
        }
        let slot = self.index(oid)?;
        let t = self.threads[slot].as_ref().unwrap();
        if t.seq != seq {
            return Err(STALE);
        }
        if !matches!(t.state, State::Ready | State::Stopped)
            || t.permit.is_some()
            || t.last.is_some()
            || self.accounts.iter().flatten().any(|a| a.rescue == oid)
        {
            return Err(BUSY);
        }
        if seq > NONE - 2 {
            return Err(EXHAUSTED);
        }
        self.time(now)?;
        self.ring.as_ref().unwrap().credit(2)?;
        let l1 = c.space.admit(thread_h, RUN)?;
        let l2 = match c.space.admit(sched_h, SCHED) {
            Ok(l) => l,
            Err(e) => {
                c.space.complete(l1)?;
                return Err(e);
            }
        };
        let drain = match Drain::new(c, self.oid) {
            Ok(d) => d,
            Err(e) => {
                c.space.complete(l1)?;
                c.space.complete(l2)?;
                return Err(e);
            }
        };
        let mut thread = self.threads[slot].take().unwrap();
        let original = thread.state;
        thread.state = State::Moving;
        thread.seq += 1;
        self.departed[slot] = Some((oid, thread.seq));
        self.outgoing += 1;
        let transfer = Transfer {
            slot,
            oid,
            seq: thread.seq,
            exec_gen: thread.exec_gen,
            wakes: thread.key.wakes.load(Acquire),
            source: self.destination(),
            destination: dst,
            drain,
            leases: [l1, l2],
            original,
        };
        self.ring.as_mut().unwrap().reserve()?;
        self.emit(c, [0, 8, oid, seq + 1, 0, 0, now, u64::from(dst.cpu)]);
        thread.key.owner.store(MOVING, Release);
        Ok(Handoff { transfer, thread })
    }

    /// The returned refusal is the only way back to the original CPU. A lost
    /// handoff cannot be reconstructed from a timeout, seq or policy-supplied ID.
    #[allow(
        clippy::result_large_err,
        reason = "The refusal returns the sole owned thread inline, without a kernel allocator"
    )]
    pub fn accept<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        handoff: Handoff<'a>,
        now: u64,
    ) -> core::result::Result<Receipt, Rejected<'a>> {
        let validate = || -> Result<usize> {
            self.runnable()?;
            self.authorize(c)?;
            let tr = &handoff.transfer;
            if tr.destination != self.destination()
                || handoff.thread.seq != tr.seq
                || handoff.thread.key.owner.load(Acquire) != MOVING
                || handoff.thread.key.oid != tr.oid
                || handoff.thread.exec_gen != tr.exec_gen
                || handoff.thread.key.wakes.load(Acquire) < tr.wakes
            {
                return Err(STALE);
            }
            if now < self.now {
                return Err(STALE);
            }
            self.ring.as_ref().unwrap().credit(1)?;
            self.vacancy(tr.oid)
        };
        let slot = match validate() {
            Ok(slot) => slot,
            Err(reason) => return Err(Rejected { handoff, reason }),
        };
        self.now = now;
        let Handoff {
            transfer,
            mut thread,
        } = handoff;
        thread.state = transfer.original;
        thread.seq += 1;
        let seq = thread.seq;
        thread.key.owner.store(u64::from(self.id), Release);
        self.threads[slot] = Some(thread);
        self.emit(
            c,
            [
                0,
                7,
                transfer.oid,
                seq,
                0,
                0,
                now,
                u64::from(transfer.source.cpu),
            ],
        );
        Ok(Receipt { transfer, seq })
    }

    fn retire_move<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        tr: &Transfer,
        r: Reply,
    ) -> Result<()> {
        self.owner(c)?;
        if tr.source != self.destination()
            || self.departed.get(tr.slot) != Some(&Some((tr.oid, tr.seq)))
        {
            return Err(STALE);
        }
        for &l in &tr.leases {
            c.space.complete(l)?
        }
        tr.drain.complete(c.space, self.oid, r)?;
        self.ring.as_mut().unwrap().release();
        self.departed[tr.slot] = None;
        self.outgoing -= 1;
        Ok(())
    }
    pub fn confirm<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        receipt: Receipt,
    ) -> Result<()> {
        let tr = receipt.transfer;
        self.retire_move(c, &tr, Reply(0, receipt.seq, u64::from(tr.destination.cpu)))
    }
    pub fn recover<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        rejected: Rejected<'a>,
        now: u64,
    ) -> Result<()> {
        let Rejected {
            handoff:
                Handoff {
                    transfer: tr,
                    mut thread,
                },
            reason,
        } = rejected;
        self.time(now)?;
        if thread.key.owner.load(Acquire) != MOVING {
            return Err(STALE);
        }
        self.retire_move(c, &tr, Reply::error(reason))?;
        thread.state = tr.original;
        thread.seq += 1;
        thread.key.owner.store(u64::from(self.id), Release);
        self.threads[tr.slot] = Some(thread);
        self.emit(
            c,
            [
                0,
                7,
                tr.oid,
                tr.seq + 1,
                0,
                0,
                now,
                u64::from(tr.destination.cpu),
            ],
        );
        Ok(())
    }
}
