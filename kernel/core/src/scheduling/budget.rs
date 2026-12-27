//! Time is in absolute monotonic ns. The adapter converts the cumulative
//! clock using ClockScale, never rounding individual execution fragments.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct External {
    pub instance: u64,
    pub subject: u64,
    handle: u64,
    lease: u64,
}
#[derive(Clone, Copy)]
pub(super) struct Account {
    pub id: u64,
    pub partition: u64,
    pub parent: u64,
    pub quantum: u64,
    pub period: u64,
    pub end: u64,
    pub free: u64,
    pub debt: u64,
    after_end: u64,
    pub children: u64,
    pub rescue: u64,
    pub external: Option<External>,
    pub closing: Option<Drain>,
}

// Refund only unspent time on removal. Otherwise repeated drop/create
// would grant multiple full quanta within a single period.
#[derive(Clone, Copy)]
pub(super) struct Spent {
    quantum: u64,
    period: u64,
    end: u64,
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b)
    }
    a
}

impl Account {
    pub fn check_reserve<const C: usize>(&self, s: &Space<C>) -> Result<()> {
        if self.closing.is_some() {
            return Err(REVOKED);
        }
        if let Some(x) = self.external
            && (x.instance != s.identity() || right(s, x.handle, 5, RUN) != Ok(self.rescue))
        {
            return Err(REVOKED);
        }
        Ok(())
    }
    fn debit(&mut self, n: u64) {
        self.debt = self
            .debt
            .checked_add(n.saturating_sub(self.free))
            .expect("debt bounded by elapsed time");
        self.free = self.free.saturating_sub(n)
    }
    fn refund(&mut self, n: u64) {
        self.free += n.saturating_sub(self.debt);
        self.debt = self.debt.saturating_sub(n);
    }
    pub fn charge(&mut self, held: u64, spent: u64) {
        if spent > held {
            self.debit(spent - held)
        } else {
            self.refund(held - spent)
        }
    }
    pub fn charge_run(&mut self, held: u64, spent: u64, now: u64) {
        self.charge(held, spent);
        // A delayed trap may still consume less than its held quantum.
        // Old-period refunds cannot offset time already spent after end.
        self.after_end = self.after_end.max(now.saturating_sub(self.end));
    }
    pub(super) fn advance(&mut self, now: u64) -> Result<()> {
        if now < self.end {
            return Ok(());
        }
        let periods = 1 + (now - self.end) / self.period;
        self.end = self
            .end
            .checked_add(periods.checked_mul(self.period).ok_or(EXHAUSTED)?)
            .ok_or(EXHAUSTED)?;
        let q = self.quantum - self.children;
        // Debt already includes any overrun beyond available credit, so
        // use a floor here, never add the same delayed interval twice.
        self.debt = self
            .debt
            .max(self.after_end)
            .saturating_sub((periods - 1) * q);
        self.after_end = 0;
        self.free = q.saturating_sub(self.debt);
        self.debt = self.debt.saturating_sub(q);
        Ok(())
    }
}

impl<const N: usize, const T: usize, const B: usize> Cpu<'_, N, T, B> {
    pub(super) fn account(&self, id: u64) -> Result<usize> {
        self.accounts
            .iter()
            .position(|x| x.is_some_and(|a| a.id == id))
            .ok_or(STALE)
    }
    // Compare the exact sum of root utilizations with 1. No floating point
    // or round-down that would allow overcommit across unequal periods.
    fn capacity(&self, ns: u64, period: u64) -> Result<()> {
        let (mut num, mut den) = (u128::from(ns), u128::from(period));
        let roots = self
            .accounts
            .iter()
            .flatten()
            .filter(|x| x.parent == 0)
            .map(|a| Spent {
                quantum: a.quantum,
                period: a.period,
                end: a.end,
            });
        let borrowed = self.first.map(|f| Spent {
            quantum: f.quantum,
            period: f.period,
            end: u64::MAX,
        });
        for a in roots
            .chain(self.retired.iter().flatten().copied())
            .chain(borrowed)
        {
            let g = gcd(den, u128::from(a.period));
            let factor = u128::from(a.period) / g;
            let left = num.checked_mul(factor).ok_or(AGAIN)?;
            let right = (den / g).checked_mul(u128::from(a.quantum)).ok_or(AGAIN)?;
            num = left.checked_add(right).ok_or(AGAIN)?;
            den = den.checked_mul(factor).ok_or(AGAIN)?;
            if num > den {
                return Err(AGAIN);
            }
            let g = gcd(num, den);
            num /= g;
            den /= g;
        }
        Ok(())
    }
    pub(super) fn create(
        &mut self,
        now: u64,
        args: [u64; 4],
        rescue: u64,
        external: Option<External>,
    ) -> Result<(u64, u64)> {
        let [q, p, partition, parent] = args;
        if partition == 0 || q == 0 || q > p {
            return Err(INVALID);
        }
        for slot in &mut self.retired {
            if slot.is_some_and(|r| r.end <= now) {
                *slot = None
            }
        }
        let pos = self
            .accounts
            .iter()
            .zip(&self.retired)
            .position(|(a, b)| a.is_none() && b.is_none())
            .ok_or(NO_RESOURCE)?;
        let id = self.last_budget.checked_add(1).ok_or(EXHAUSTED)?;
        let end = if parent == 0 {
            self.capacity(q, p)?;
            now.checked_add(p).ok_or(EXHAUSTED)?
        } else {
            let idx = self.account(parent)?;
            let a = self.accounts[idx].as_mut().unwrap();
            if a.rescue != 0 {
                return Err(DENIED);
            }
            if a.period != p {
                return Err(INVALID);
            }
            if a.closing.is_some() {
                return Err(BUSY);
            }
            if a.free < q || now >= a.end {
                return Err(AGAIN);
            }
            a.free -= q;
            a.children += q;
            a.end
        };
        self.accounts[pos] = Some(Account {
            id,
            partition,
            parent,
            quantum: q,
            period: p,
            end,
            free: q,
            debt: 0,
            after_end: 0,
            children: 0,
            rescue,
            external,
            closing: None,
        });
        self.last_budget = id;
        Ok((id, end))
    }

    /// ABI 0418. Install the first subject reserve before its first entry, never
    /// by creating a second clock after bootstrap. Admin is a trusted fact.
    pub fn reserve_entry<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        h: u64,
        ns: u64,
        period: u64,
        now: u64,
    ) -> Result<u64> {
        self.runnable()?;
        if !c.admin || c.subject == 0 {
            return Err(DENIED);
        }
        right(c.space, crate::invoke::ADMIN, 4, 16)?;
        if self.binding.is_some() || self.accounts.iter().flatten().any(|a| a.external.is_some()) {
            self.executor(c)?
        }
        self.time(now)?;
        let oid = right(c.space, h, 5, RUN)?;
        let i = self.index(oid)?;
        if self.first.is_some_and(|f| f.oid == oid)
            || self.accounts.iter().flatten().any(|a| a.rescue == oid)
        {
            return Err(BUSY);
        }
        let thread = self.threads[i].as_ref().unwrap();
        if thread.state == State::Exited {
            return Err(BUSY);
        }
        let instance = c.space.ensure_instance()?;
        let lease = c.space.admit(h, RUN)?;
        let x = External {
            instance,
            subject: c.subject,
            handle: h,
            lease,
        };
        match self.create(now, [ns, period, thread.key.partition, 0], oid, Some(x)) {
            Ok(r) => Ok(r.0),
            Err(e) => {
                c.space.complete(lease)?;
                Err(e)
            }
        }
    }

    /// ABI 0419. The trusted path inventory must certify a replacement for
    /// every critical role. The ordinary strategy cannot assert this fact.
    pub fn unreserve<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        id: u64,
        fallback: bool,
    ) -> Result<u64> {
        if !c.admin {
            return Err(DENIED);
        }
        right(c.space, crate::invoke::ADMIN, 4, 16)?;
        self.executor(c)?;
        let idx = self.account(id)?;
        let a = self.accounts[idx].as_mut().unwrap();
        if a.external.is_none() {
            return Err(DENIED);
        }
        if !fallback
            || a.closing.is_some()
            || self.binding.as_ref().is_some_and(|b| b.rescue == a.rescue)
        {
            return Err(BUSY);
        }
        let d = Drain::new(c, self.oid)?;
        a.closing = Some(d);
        Ok(d.key.1)
    }

    /// ABI 0411. Only the validated boot-root authority can issue a root budget.
    pub fn budget<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        args: [u64; 4],
        now: u64,
    ) -> Result<(u64, u64)> {
        self.runnable()?;
        self.authorize(c)?;
        if args[3] == 0 && !c.boot_root {
            return Err(DENIED);
        }
        self.time(now)?;
        self.create(now, args, 0, None)
    }

    /// 0414 closes admission first. Existing owners are recalled by poll;
    /// an executing thread is charged only on actual trap return.
    pub fn drop_budget<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        id: u64,
    ) -> Result<u64> {
        self.runnable()?;
        self.authorize(c)?;
        let idx = self.account(id)?;
        let a = self.accounts[idx].as_mut().unwrap();
        if a.rescue != 0 {
            return Err(DENIED);
        }
        if a.children != 0 || a.closing.is_some() {
            return Err(BUSY);
        }
        let d = Drain::new(c, self.oid)?;
        a.closing = Some(d);
        Ok(d.key.1)
    }
    pub(super) fn release_account(&mut self, idx: usize) -> Result<()> {
        let a = self.accounts[idx].ok_or(STALE)?;
        if a.parent != 0 {
            let p = self.account(a.parent)?;
            let parent = self.accounts[p].as_mut().unwrap();
            parent.children -= a.quantum;
            parent.refund(a.free);
            parent.debit(a.debt);
        } else if a.debt != 0 {
            return Err(AGAIN);
        }
        if a.parent == 0 && a.free < a.quantum && self.now < a.end {
            self.retired[idx] = Some(Spent {
                quantum: a.quantum - a.free,
                period: a.period,
                end: a.end,
            });
        }
        self.accounts[idx] = None;
        Ok(())
    }

    // Critical recovery must not depend on free ordinary event slots.
    pub(super) fn drain_reserved<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        now: u64,
    ) -> Result<()> {
        for i in 0..B {
            if let Some(a) = self.accounts[i].as_mut()
                && let Some(x) = a.external
                && let Some(d) = a.closing
            {
                a.advance(now)?;
                if a.debt != 0 {
                    continue;
                }
                self.release_account(i)?;
                c.space.complete(x.lease)?;
                d.complete(c.space, self.oid, Reply(0, 0, 0))?;
            }
        }
        Ok(())
    }
    // All old-period permissions are first retired by poll().
    pub(super) fn replenish<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        now: u64,
    ) -> Result<()> {
        for idx in 0..B {
            let Some(a) = self.accounts[idx].as_mut() else {
                continue;
            };
            if now >= a.end {
                let id = a.id;
                let publish = a.rescue == 0 && a.closing.is_none();
                if publish {
                    self.ring.as_ref().ok_or(STALE)?.credit(1)?
                }
                a.advance(now)?;
                if publish {
                    self.emit(c, [0, 11, 0, 0, 0, 0, now, id]);
                }
            }
        }
        for idx in 0..B {
            if let Some(a) = self.accounts[idx]
                && let Some(d) = a.closing
            {
                if a.parent == 0 && a.debt != 0 {
                    continue;
                }
                self.release_account(idx)?;
                d.complete(c.space, self.oid, Reply(0, 0, 0))?;
            }
        }
        Ok(())
    }
}
