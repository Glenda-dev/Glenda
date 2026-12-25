//! Protected reservation slot for one boot-CPU rescue carrier. The owner
//! serializes this slot with the Thread, including ordinary permit admission.
//! §0410 here covers only the budget reference, not the scheduler rings.
use super::*;

#[derive(Debug)]
struct Meter {
    epoch: u64,
    period: u64,
    quantum: u64,
    spent: u64,
    last: u64,
    start: Option<u64>,
}
impl Meter {
    fn new(now: u64, hz: u64, ns: u64, period: u64) -> Result<Self> {
        let ticks = |n: u64, exact: bool| {
            let scaled = u128::from(n) * u128::from(hz);
            if scaled < 1_000_000_000 || exact && !scaled.is_multiple_of(1_000_000_000) {
                return Err(RANGE);
            }
            u64::try_from(scaled / 1_000_000_000).map_err(|_| RANGE)
        };
        // An inexact TSC quantum rounds down, never widening the grant.
        let quantum = ticks(ns, false)?;
        let period = ticks(period, true)?;
        if quantum > period || now.checked_add(period).is_none() {
            return Err(RANGE);
        }
        Ok(Self {
            epoch: now,
            period,
            quantum,
            spent: 0,
            last: now,
            start: None,
        })
    }
    fn open(&mut self, now: u64) -> Result<u64> {
        if self.start.is_some() {
            return Err(BUSY);
        }
        if now < self.last {
            return Err(STALE);
        }
        let n = (now - self.epoch) / self.period;
        let epoch = self.epoch + n * self.period;
        let end = epoch.checked_add(self.period).ok_or(RANGE)?;
        // Excess IRQ latency is debt. Missed periods pay it off, but never
        // accumulate positive credit. All charge arithmetic is in local ticks.
        self.spent = self.spent.saturating_sub(n * self.quantum);
        self.epoch = epoch;
        self.last = now;
        if self.spent >= self.quantum {
            return Err(AGAIN);
        }
        self.start = Some(now);
        Ok(now.saturating_add(self.quantum - self.spent).min(end))
    }
    fn close(&mut self, now: u64) -> Result<u64> {
        let start = self.start.ok_or(STALE)?;
        let elapsed = now.checked_sub(start).ok_or(STALE)?;
        let mut spent = self.spent.checked_add(elapsed).ok_or(RANGE)?;
        let boundary = self.epoch + self.period;
        if now > boundary {
            // Unused old credit cannot cover execution in the next period.
            spent = spent.max(self.quantum.checked_add(now - boundary).ok_or(RANGE)?);
        }
        self.spent = spent;
        self.start = None;
        self.last = now;
        Ok(elapsed)
    }
}

pub struct Slot {
    id: u64,
    owner: Instance,
    branch: u64,
    ns: u64,
    period: u64,
    bound: bool,
    claimed: Option<Instance>,
    meter: Meter,
    retired: bool,
}
impl Slot {
    /// §0418. Exactly one slot is provisioned for this boot; its protected
    /// root OID is never recycled. No registration or elevation occurs here.
    pub fn reserve<const N: usize>(
        c: &Caller<N>,
        admin: u64,
        thread: &Carrier,
        args: [u64; 4],
        boot: &BootInfo<'_>,
        now: u64,
    ) -> Result<Self> {
        if !c.first() || admin != ADMIN || require(c.space, admin, 4, CTL | BIND)?.oid != SPACE {
            return Err(DENIED);
        }
        let [h, cpu, ns, period] = args;
        let root = thread.thread(c, h, RUN)?;
        thread.execution(thread.current, State::Ready)?;
        if root.branch != thread.root_branch
            || thread.current.cpu != cpu
            || !boot
                .cpus()
                .any(|x| x.index as u64 == cpu && x.hwid == boot.boot_cpu())
        {
            return Err(DENIED);
        }
        // This restricted backend admits only equal-period reservations.
        if period != boot.first_period()
            || ns > period.checked_sub(boot.first_budget()).ok_or(RANGE)?
        {
            return Err(RANGE);
        }
        Ok(Self {
            id: root.oid,
            owner: thread.current,
            branch: root.branch,
            ns,
            period,
            bound: false,
            claimed: None,
            meter: Meter::new(now, boot.clock_hz(), ns, period)?,
            retired: false,
        })
    }
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn bind<const N: usize>(
        &mut self,
        c: &Caller<N>,
        sched: u64,
        boot: &BootInfo<'_>,
        terms: [u64; 3],
    ) -> Result<()> {
        let grant = require(c.space, sched, 4, 1 << 17)?;
        let [h, ns, period] = terms;
        let t = require(c.space, h, 5, RUN)?;
        if !c.first()
            || t.oid != self.owner.oid
            || t.branch != self.branch
            || !boot.grants().enumerate().any(|(i, g)| {
                g.kind == 6 && g.id == self.owner.cpu && 0x106 + i as u64 == grant.oid
            })
        {
            return Err(DENIED);
        }
        if self.retired {
            return Err(STALE);
        }
        if ns != self.ns || period != self.period {
            return Err(INVALID);
        }
        if self.bound {
            return Err(BUSY);
        }
        self.bound = true;
        Ok(())
    }
    pub fn claim(&mut self, t: &Carrier) -> Result<()> {
        if !self.bound || self.retired {
            return Err(DENIED);
        }
        if self.claimed.is_some() {
            return Err(BUSY);
        }
        let i = t.current;
        t.execution(i, State::Ready)?;
        if i.oid != self.owner.oid
            || i.cpu != self.owner.cpu
            || i.generation != self.owner.generation
            || i.seq < self.owner.seq
        {
            return Err(STALE);
        }
        self.claimed = Some(i);
        Ok(())
    }
    pub fn open(&mut self, active: Instance, now: u64) -> Result<u64> {
        let ready = self.claimed.ok_or(DENIED)?;
        if active
            != (Instance {
                seq: ready.seq.checked_add(2).ok_or(RANGE)?,
                ..ready
            })
        {
            return Err(STALE);
        }
        self.meter.open(now)
    }
    pub fn close(&mut self, now: u64) -> Result<u64> {
        self.meter.close(now)
    }
    pub fn next(&self) -> Result<u64> {
        self.meter.epoch.checked_add(self.meter.period).ok_or(RANGE)
    }
    pub fn settle(&mut self) -> Result<()> {
        if self.meter.start.is_some() {
            return Err(BUSY);
        }
        let ready = self.claimed.ok_or(STALE)?;
        self.owner.seq = ready.seq.checked_add(4).ok_or(RANGE)?;
        self.claimed = None;
        Ok(())
    }
    pub fn unbind(&mut self) -> Result<()> {
        if !self.bound {
            return Err(STALE);
        }
        if self.claimed.is_some() {
            return Err(BUSY);
        }
        self.bound = false;
        Ok(())
    }
    pub fn release(&mut self, id: u64) -> Result<()> {
        if self.id != id || self.retired {
            return Err(STALE);
        }
        if self.bound || self.claimed.is_some() {
            return Err(BUSY);
        }
        self.retired = true;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unused_credit_expires_and_late_irqs_charge_future_periods() {
        let mut m = Meter::new(100, 1_000_000_000, 4, 10).unwrap();
        assert_eq!(m.open(100), Ok(104));
        assert_eq!(m.open(100), Err(BUSY));
        assert_eq!(m.close(99), Err(STALE));
        assert_eq!(m.close(101), Ok(1));
        assert_eq!(m.close(101), Err(STALE));
        assert_eq!(m.open(110), Ok(114));
        assert_eq!(m.close(119), Ok(9));
        assert_eq!(m.open(119), Err(AGAIN));
        assert_eq!(m.open(120), Err(AGAIN));
        assert_eq!(m.open(130), Ok(133));
        assert_eq!(m.close(131), Ok(1));
        assert_eq!(m.open(130), Err(STALE));
        assert_eq!(m.open(139), Ok(140));
    }
    #[test]
    fn crossing_boundary_cannot_spend_old_credit_in_the_next_period() {
        let mut m = Meter::new(100, 1_000_000_000, 4, 10).unwrap();
        assert_eq!(m.open(109), Ok(110));
        assert_eq!(m.close(112), Ok(3));
        assert_eq!(m.open(112), Ok(114));
        assert_eq!(m.close(114), Ok(2));
        assert_eq!(m.open(115), Err(AGAIN));
        assert_eq!(m.open(120), Ok(124));
    }

    #[test]
    fn stopped_or_unstarted_claims_cannot_be_billed_twice() {
        let ready = Instance {
            oid: 1,
            generation: 1,
            seq: 3,
            cpu: 0,
        };
        let active = Instance { seq: 5, ..ready };
        let mut slot = Slot {
            id: 1,
            owner: ready,
            branch: 1,
            ns: 4,
            period: 10,
            bound: true,
            claimed: Some(ready),
            meter: Meter::new(100, 1_000_000_000, 4, 10).unwrap(),
            retired: false,
        };
        assert_eq!(slot.open(ready, 100), Err(STALE));
        assert_eq!(slot.open(Instance { cpu: 1, ..active }, 100), Err(STALE));
        assert_eq!(
            slot.open(
                Instance {
                    generation: 2,
                    ..active
                },
                100
            ),
            Err(STALE)
        );
        assert_eq!(slot.open(active, 100), Ok(104));
        assert_eq!(slot.settle(), Err(BUSY));
        assert_eq!(slot.unbind(), Err(BUSY));
        assert_eq!(slot.close(101), Ok(1));
        assert_eq!(slot.settle(), Ok(()));
        assert_eq!(slot.settle(), Err(STALE));
        assert_eq!(slot.open(active, 101), Err(DENIED));
        assert_eq!(slot.release(1), Err(BUSY));
        assert_eq!(slot.unbind(), Ok(()));
        assert_eq!(slot.release(1), Ok(()));
        assert_eq!(slot.release(1), Err(STALE));
    }

    #[test]
    fn invalid_or_unrepresentable_intervals_fail_closed() {
        for (now, hz, ns, p) in [
            (0, 3, 1, 2),
            (0, 1_000_000_000, 3, 2),
            (u64::MAX, 1_000_000_000, 1, 2),
            (0, 0, 1, 1),
        ] {
            assert_eq!(Meter::new(now, hz, ns, p).unwrap_err(), RANGE);
        }
    }
}
