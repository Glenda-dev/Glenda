//! Cold-path CPU management. A common Online is required only on state
//! transitions, never during admission, selection or trap return.
use super::*;

pub struct Online(AtomicU64);
impl Online {
    /// Number of authenticated online CPUs (normally one at bootstrap).
    pub const fn new(count: u32) -> Self {
        assert!(count > 0);
        Self(AtomicU64::new(count as u64))
    }
    pub fn count(&self) -> u64 {
        self.0.load(Acquire)
    }
}

pub(super) struct Change<'a> {
    online: bool,
    census: &'a Online,
    instance: u64,
    lease: u64,
    drain: Drain,
}

/// For offline: old state saved, remote publications and readers drained,
/// devices and timers handed off, stale hardware accesses invalidated.
/// For online: trap context, private root and timers ready. AGAIN retains
/// ownership; all other failures quarantine the generation.
pub trait CpuBarrier {
    fn change(&mut self, cpu: u32, epoch: u64, online: bool) -> Result<()>;
}

impl<'a, const N: usize, const T: usize, const B: usize> Cpu<'a, N, T, B> {
    pub const fn offline(id: u32, sched_oid: u64) -> Self {
        let mut p = Self::new(id, 1, sched_oid);
        p.online = false;
        p
    }
    pub(super) fn runnable(&self) -> Result<()> {
        if self.isolated {
            return Err(-21);
        }
        if !self.online || self.change.is_some() {
            return Err(BUSY);
        }
        Ok(())
    }
    /// 0417
    pub fn cpu_info<const C: usize, const W: usize>(
        &self,
        c: &Context<C, W>,
    ) -> Result<(u64, u64)> {
        self.target(c)?;
        if self.isolated {
            return Err(-21);
        }
        Ok((
            self.cpu_epoch,
            if self.change.is_some() {
                2
            } else {
                u64::from(self.online)
            },
        ))
    }
    /// ABI 0416. A single platform census covers every online CPU. Requiring
    /// prior Stop/Move instead of waiting under the CPU guard is deliberate.
    pub fn cpu_control<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        epoch: u64,
        action: u64,
        census: &'a Online,
    ) -> Result<u64> {
        self.target(c)?;
        right(c.space, c.target, 4, 16 | SCHED)?;
        if self.isolated {
            return Err(-21);
        }
        if epoch != self.cpu_epoch {
            return Err(STALE);
        }
        if epoch == NONE {
            return Err(EXHAUSTED);
        }
        let online = match action {
            1 => true,
            2 => false,
            _ => return Err(INVALID),
        };
        if self.change.is_some()
            || online == self.online
            || self.active.is_some()
            || self.outgoing != 0
            || self
                .threads
                .iter()
                .flatten()
                .any(|t| !matches!(t.state, State::Stopped | State::Exited) || t.last.is_some())
            || self
                .accounts
                .iter()
                .flatten()
                .any(|a| a.rescue == 0 || a.external.is_some())
        {
            return Err(BUSY);
        }
        if let Some(r) = &self.ring {
            self.authorize(c)?;
            r.credit(1)?
        }
        let instance = c.space.ensure_instance()?;
        let lease = c.space.admit(c.target, 16 | SCHED)?;
        if !online
            && census
                .0
                .try_update(AcqRel, Acquire, |v| if v > 1 { Some(v - 1) } else { None })
                .is_err()
        {
            c.space.complete(lease)?;
            return Err(BUSY);
        }
        let drain = match Drain::new(c, self.oid) {
            Ok(d) => d,
            Err(e) => {
                if !online {
                    census.0.fetch_add(1, Release);
                }
                c.space.complete(lease)?;
                return Err(e);
            }
        };
        if let Some(r) = self.ring.as_mut() {
            r.reserve()?
        }
        self.change = Some(Change {
            online,
            census,
            instance,
            lease,
            drain,
        });
        Ok(drain.key.1)
    }
    pub fn complete_control<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        now: u64,
        hal: &mut impl CpuBarrier,
    ) -> Result<()> {
        let change = self.change.as_ref().ok_or(STALE)?;
        if c.space.identity() != change.instance || c.subject != change.drain.subject {
            return Err(DENIED);
        }
        if now < self.now {
            return Err(STALE);
        }
        let result = hal.change(self.id, self.cpu_epoch, change.online);
        if result == Err(AGAIN) {
            return result;
        }
        let change = self.change.take().unwrap();
        if result.is_err() {
            self.isolated = true;
            change
                .drain
                .complete(c.space, self.oid, Reply::error(-21))?;
            return Err(-21);
        }
        self.now = now;
        self.online = change.online;
        self.cpu_epoch += 1;
        if let Some(r) = &mut self.ring {
            r.cpu_epoch(self.cpu_epoch);
            r.release();
            self.emit(c, [0, 10, 0, 0, 0, 0, now, self.cpu_epoch]);
        }
        if self.online {
            change.census.0.fetch_add(1, Release);
        }
        c.space.complete(change.lease)?;
        change.drain.complete(
            c.space,
            self.oid,
            Reply(0, self.cpu_epoch, u64::from(self.online)),
        )
    }
}

impl<const N: usize, const T: usize, const B: usize> Cpu<'_, N, T, B> {
    /// Only transfer a scheduler to a different management context after
    /// the previous policy, execution and all its loans have retired.
    pub fn detached(&self) -> Result<(u32, u64, bool)> {
        if self.isolated {
            return Err(-21);
        }
        if self.binding.is_some()
            || self.ring.is_some()
            || self.change.is_some()
            || self.first.is_some()
            || self.active.is_some()
            || self.outgoing != 0
            || self.accounts.iter().any(Option::is_some)
            || self.threads.iter().flatten().any(|t| {
                t.permit.is_some()
                    || t.last.is_some()
                    || !matches!(t.state, State::Stopped | State::Exited)
            })
        {
            return Err(BUSY);
        }
        Ok((self.id, self.cpu_epoch, self.online))
    }
}
