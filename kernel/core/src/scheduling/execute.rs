use super::*;

impl<const N: usize, const T: usize, const B: usize> Cpu<'_, N, T, B> {
    pub(super) fn flush_latest(&mut self) {
        // Keep subsequent recovery facts private after an uncertain
        // platform retirement. Quarantined aliases must never be reused.
        if self.binding.as_ref().is_some_and(|b| b.isolated) {
            return;
        }
        let Some(ring) = self.ring.as_mut() else {
            return;
        };
        let mut more = false;
        for t in self.threads.iter_mut().flatten() {
            if let Some(event) = t.last {
                if ring.credit(1).is_err() {
                    more = true;
                    break;
                }
                ring.emit(event);
                t.last = None;
            }
        }
        ring.latest(more)
    }
    // A ready or rescue-preemption state can be coalesced. A settlement,
    // fault or exit always has separate immutable capacity.
    fn state_event<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        i: usize,
        r: Record,
    ) {
        self.threads[i].as_mut().unwrap().last = Some(r);
        self.flush_latest();
        self.notify(c)
    }
    pub fn ready<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        h: u64,
        seq: u64,
        now: u64,
    ) -> Result<u64> {
        self.runnable()?;
        self.executor(c)?;
        let oid = right(c.space, h, 5, RUN)?;
        if !self
            .accounts
            .iter()
            .flatten()
            .any(|a| a.external.is_some() && a.rescue == oid && a.check_reserve(c.space).is_ok())
        {
            self.live(c.space)?
        }
        let i = self.index(oid)?;
        self.time(now)?;
        let t = self.threads[i].as_mut().unwrap();
        if t.seq != seq {
            return Err(STALE);
        }
        if t.state != State::Stopped {
            return Err(BUSY);
        }
        t.seq = t.seq.checked_add(1).ok_or(EXHAUSTED)?;
        t.state = State::Ready;
        self.state_event(c, i, [0, 1, oid, seq + 1, 0, 0, now, 0]);
        Ok(seq + 1)
    }

    /// The wait owner supplies the original blocked seq and rechecks its
    /// condition under the thread guard. An old completion cannot wake a
    /// second wait. Posts accumulated while migrating remain on Identity.
    pub fn wake<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        oid: u64,
        seq: u64,
        now: u64,
    ) -> Result<u64> {
        self.runnable()?;
        self.executor(c)?;
        self.time(now)?;
        let i = self.index(oid)?;
        let t = self.threads[i].as_mut().unwrap();
        if t.seq != seq {
            return Err(STALE);
        }
        if t.state != State::Blocked {
            return Err(BUSY);
        }
        let observed = t.key.wakes.load(Acquire);
        if observed == t.consumed {
            return Err(AGAIN);
        }
        t.seq = seq.checked_add(1).ok_or(EXHAUSTED)?;
        t.consumed = observed;
        t.state = if t.permit.is_some() {
            State::Permitted
        } else {
            State::Ready
        };
        self.state_event(c, i, [0, 1, oid, seq + 1, 0, 0, now, 0]);
        Ok(seq + 1)
    }

    /// ABI 0412. No rejected item advances head or consumes an ID.
    pub fn schedule<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        epoch: u64,
        first: u64,
        count: u64,
        now: u64,
    ) -> Reply {
        if let Err(e) = self.runnable().and_then(|_| self.authorize(c)) {
            return Reply::error(e);
        }
        let ring = self.ring.as_ref().unwrap();
        if ring.epoch != epoch || ring.head != first {
            return Reply::error(STALE);
        }
        if count == 0 || count > N as u64 {
            return Reply::error(RANGE);
        }
        if let Err(e) = self.time(now) {
            return Reply::error(e);
        }
        for accepted in 0..count {
            let record = self.ring.as_ref().unwrap().snapshot();
            if let Err(e) = self.admit(c.space, record, now) {
                return Reply(e, accepted, self.ring.as_ref().unwrap().head);
            }
        }
        Reply(0, count, self.ring.as_ref().unwrap().head)
    }
    fn admit<const C: usize>(&mut self, s: &mut Space<C>, record: Record, now: u64) -> Result<()> {
        let [h, seq, epoch, budget, ns, until, id, flags] = record;
        let oid = right(s, h, 5, RUN)?;
        let i = self.index(oid)?;
        let idx = self.account(budget)?;
        let a = self.accounts[idx].as_mut().unwrap();
        let t = self.threads[i].as_mut().unwrap();
        if a.partition != t.key.partition || a.rescue != 0 {
            return Err(DENIED);
        }
        if flags > 1 || ns == 0 || until == NONE || id == 0 {
            return Err(INVALID);
        }
        if seq != t.seq || epoch != self.cpu_epoch {
            return Err(STALE);
        }
        if t.exec_gen == NONE || t.seq > NONE - 4 {
            return Err(EXHAUSTED);
        }
        if t.permit.is_some()
            || a.closing.is_some()
            || t.state
                != if flags == 1 {
                    State::Blocked
                } else {
                    State::Ready
                }
        {
            return Err(BUSY);
        }
        if until <= now || until > a.end {
            return Err(RANGE);
        }
        if ns > a.free {
            return Err(AGAIN);
        }
        let lease = s.admit(h, RUN)?;
        let ring = self.ring.as_mut().unwrap();
        if let Err(e) = ring.admit(id) {
            s.complete(lease)?;
            return Err(e);
        }
        a.free -= ns;
        t.permit = Some(Permit {
            record,
            order: ring.head,
            lease,
            account: idx,
        });
        if flags == 0 {
            t.seq += 1;
            t.state = State::Permitted
        }
        ring.commit();
        Ok(())
    }
    /// Poll expiry and revoked leases without waiting for an executing CPU.
    /// The architecture must first return the running token at a trap boundary.
    pub fn poll<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        now: u64,
    ) -> Result<()> {
        self.executor(c)?;
        self.time(now)?;
        if self.active.is_some() {
            return Err(BUSY);
        }
        let revoked = self.binding.is_some() && self.live(c.space).is_err();
        for i in 0..T {
            let Some(t) = self.threads[i].as_mut() else {
                continue;
            };
            let Some(p) = t.permit else { continue };
            let a = self.accounts[p.account].as_mut().unwrap();
            let why = if revoked
                || a.closing.is_some()
                || right(c.space, p.record[0], 5, RUN) != Ok(t.key.oid)
            {
                REVOKED
            } else if now >= p.record[5] {
                TIMEOUT
            } else {
                continue;
            };
            a.charge(p.record[4], 0);
            t.permit = None;
            if t.state == State::Permitted {
                t.state = State::Ready;
                t.seq += 1
            }
            t.last = None;
            c.space.complete(p.lease)?;
            self.ring.as_mut().unwrap().settle([
                0,
                4,
                t.key.oid,
                t.seq,
                p.record[6],
                0,
                now,
                why as u64,
            ]);
        }
        self.flush_latest();
        self.notify(c);
        self.drain_reserved(c, now)?;
        if !revoked {
            self.replenish(c, now)?
        }
        Ok(())
    }
    pub fn needs_recall<const C: usize>(&self, s: &Space<C>, now: u64) -> bool {
        let Some((e, i)) = self.active else {
            return false;
        };
        if now >= e.deadline {
            return true;
        }
        if e.decision == 0
            && let Some(a) = self.accounts.iter().flatten().find(|a| a.rescue == e.oid)
            && a.external.is_some()
        {
            return a.check_reserve(s).is_err();
        }
        if self.live(s).is_err() {
            return true;
        }
        self.threads[i].as_ref().unwrap().permit.is_some_and(|p| {
            self.accounts[p.account].unwrap().closing.is_some()
                || right(s, p.record[0], 5, RUN) != Ok(e.oid)
        })
    }
    /// Select by the original acceptance order, not by wake order or opaque
    /// decision ID. Unfulfilled conditional decisions do not block later work.
    pub fn dispatch<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        now: u64,
        timer: u64,
    ) -> Result<Execution> {
        self.runnable()?;
        // Expired permissions are removed before attempting to publish
        // replenishments. A deferred kind-11 must never block a different
        // account whose valid decision already owns its settlement slot.
        match self.poll(c, now) {
            Err(AGAIN)
                if self
                    .ring
                    .as_ref()
                    .is_some_and(|r| r.credit(1) == Err(AGAIN)) => {}
            result => result?,
        }
        self.live(c.space)?;
        let (_, i, ns, until, id) = self
            .threads
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let t = t.as_ref()?;
                let p = t.permit?;
                (t.state == State::Permitted).then_some((
                    p.order,
                    i,
                    p.record[4],
                    p.record[5],
                    p.record[6],
                ))
            })
            .min_by_key(|r| r.0)
            .ok_or(AGAIN)?;
        self.start(i, id, now, now.saturating_add(ns).min(until).min(timer))
    }

    /// Recovery is independent of ordinary admission and terminal capacity.
    pub fn rescue<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        oid: u64,
        now: u64,
        timer: u64,
    ) -> Result<Execution> {
        self.runnable()?;
        self.executor(c)?;
        self.time(now)?;
        if self.active.is_some() {
            return Err(BUSY);
        }
        let i = self.index(oid)?;
        let live = self.live(c.space);
        let a = self
            .accounts
            .iter_mut()
            .flatten()
            .find(|a| a.rescue == oid)
            .ok_or(DENIED)?;
        a.check_reserve(c.space)?;
        if a.external.is_none() {
            live?;
        }
        if self.threads[i].as_ref().unwrap().state != State::Ready {
            return Err(BUSY);
        }
        a.advance(now)?;
        let deadline = now.saturating_add(a.free).min(a.end).min(timer);
        self.start(i, 0, now, deadline)
    }

    fn start(&mut self, i: usize, id: u64, now: u64, deadline: u64) -> Result<Execution> {
        if deadline <= now {
            return Err(AGAIN);
        }
        let t = self.threads[i].as_mut().unwrap();
        if t.key.owner.load(Acquire) != u64::from(self.id) {
            return Err(STALE);
        }
        if t.exec_gen == NONE || t.seq > NONE - 3 {
            return Err(EXHAUSTED);
        }
        t.state = State::Running;
        t.seq += 1;
        let e = Execution {
            oid: t.key.oid,
            exec_gen: t.exec_gen,
            seq: t.seq,
            cpu: self.id,
            cpu_epoch: self.cpu_epoch,
            decision: id,
            started: now,
            deadline,
        };
        self.active = Some((e, i));
        Ok(e)
    }

    /// Exactly once, after saving machine state and retiring the user root.
    /// A duplicated return, even one with the same OID, cannot debit a budget.
    pub fn finish<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        e: Execution,
        reason: Return,
        now: u64,
    ) -> Result<u64> {
        self.runnable()?;
        self.executor(c)?;
        let (expected, i) = self.active.ok_or(STALE)?;
        if expected != e {
            return Err(STALE);
        }
        self.time(now)?;
        let elapsed = now - e.started;
        let (state, kind, detail) = match reason {
            Return::Preempt => (State::Ready, 3, 0),
            Return::Block => (State::Blocked, 2, 0),
            Return::Stop => (State::Stopped, 5, 0),
            Return::Exit(code) => (State::Exited, 6, code),
            Return::Fault(0) => return Err(INVALID),
            Return::Fault(stop) => (State::Fault, 9, stop),
        };
        let t = self.threads[i].as_mut().unwrap();
        if kind == 6 && t.exec_gen == NONE {
            return Err(EXHAUSTED);
        }
        let event = [0, kind, e.oid, t.seq + 1, e.decision, elapsed, now, detail];
        if let Some(p) = t.permit.take() {
            self.accounts[p.account]
                .as_mut()
                .unwrap()
                .charge_run(p.record[4], elapsed, now);
            c.space.complete(p.lease)?;
            self.ring.as_mut().unwrap().settle(event);
            t.last = None;
        } else {
            let a = self
                .accounts
                .iter_mut()
                .flatten()
                .find(|a| a.rescue == e.oid)
                .unwrap();
            a.charge_run(0, elapsed, now);
            t.last = Some(event);
        }
        t.seq += 1;
        t.state = state;
        if kind == 6 {
            t.exec_gen += 1
        }
        if kind == 2 && t.key.wakes.load(Acquire) != t.consumed {
            // Publication before the block cut cannot be lost. A publication
            // after this load is visible in the next acquire of the wait owner.
            let seq = t.seq;
            self.active = None;
            self.wake(c, e.oid, seq, now)?;
        }
        self.active = None;
        self.flush_latest();
        self.notify(c);
        Ok(elapsed)
    }
}
