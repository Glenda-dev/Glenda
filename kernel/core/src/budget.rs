//! Periodic budget of the boot CPU's first subject. Products of clock Hz
//! and nanoseconds are kept exact until an interrupt target is requested.

const TICK: u128 = 1_000_000_000;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Window {
    /// The CPU may resume the subject at this tick.
    pub ready: u64,
    /// Program the timer at this absolute tick.
    pub expires: u64,
}

pub struct FirstBudget {
    quantum: u128,
    period: u128,
    start: u128,
    limit: u128,
    idle: Option<(u64, u128)>,
}

fn tick(value: u128) -> Option<u64> {
    value.div_ceil(TICK).try_into().ok()
}

impl FirstBudget {
    pub fn new(start_ticks: u64, hz: u64, budget_ns: u64, period_ns: u64) -> Option<(Self, u64)> {
        if hz == 0 || budget_ns == 0 || budget_ns > period_ns {
            return None;
        }
        let quantum = u128::from(budget_ns) * u128::from(hz);
        let period = u128::from(period_ns) * u128::from(hz);
        let start = u128::from(start_ticks) * TICK;
        let limit = start.checked_add(quantum)?;
        let initial = tick(limit)?;
        Some((
            Self {
                quantum,
                period,
                start,
                limit,
                idle: None,
            },
            initial,
        ))
    }

    /// Charge time past the programmed limit, including delay in servicing
    /// the interrupt. Whole quanta of excess skip entire replenishments.
    /// A failed computation leaves the last valid window intact.
    pub fn preempt(&mut self, now_ticks: u64) -> Option<Window> {
        let window = self.preempt_for_idle(now_ticks)?;
        self.idle = None;
        Some(window)
    }

    /// Parking before expiration preserves only the unspent fraction of
    /// this first-subject period, never a fresh quantum for the same period.
    pub fn idle(&mut self, now_ticks: u64) -> Option<()> {
        if self.idle.is_some() {
            return None;
        }
        let now = u128::from(now_ticks) * TICK;
        if now >= self.limit {
            self.preempt_for_idle(now_ticks)?;
        } else {
            if now < self.start {
                return None;
            }
            self.idle = Some((now_ticks, now));
        }
        Some(())
    }

    /// Withhold this replenishment until resume_after_idle.
    pub fn preempt_for_idle(&mut self, now_ticks: u64) -> Option<Window> {
        if self.idle.is_some() {
            return None;
        }
        let now = u128::from(now_ticks) * TICK;
        let overrun = now.checked_sub(self.limit)?;
        let intervals = 1 + overrun / self.quantum;
        let start = self
            .start
            .checked_add(intervals.checked_mul(self.period)?)?;
        let remaining = self.quantum - overrun % self.quantum;
        let ready = start.max(now);
        let limit = ready
            .checked_add(remaining)?
            .min(start.checked_add(self.period)?);
        let window = Window {
            ready: tick(ready)?,
            expires: tick(limit)?,
        };
        self.start = start;
        self.limit = limit;
        self.idle = Some((now_ticks, ready));
        Some(window)
    }

    /// Called exactly once by the masked boot CPU if an independent subject
    /// occupied the CPU after a genuine expiration. Never extend the period
    /// or forgive interrupt debt in the pending replenishment. Missed whole
    /// periods are discarded, not accumulated.
    pub fn resume_after_idle(&mut self, now_ticks: u64) -> Option<Window> {
        let (stopped, pending) = self.idle?;
        if now_ticks < stopped {
            return None;
        }
        let now = u128::from(now_ticks) * TICK;
        let skip = now.saturating_sub(self.start) / self.period;
        let start = self.start.checked_add(skip.checked_mul(self.period)?)?;
        let ready = pending.max(now);
        let remaining = if skip == 0 {
            self.limit.checked_sub(pending)?
        } else {
            self.quantum
        };
        let limit = ready
            .checked_add(remaining)?
            .min(start.checked_add(self.period)?);
        let window = Window {
            ready: tick(ready)?,
            expires: tick(limit)?,
        };
        if window.ready >= window.expires {
            return None;
        }
        self.start = start;
        self.limit = limit;
        self.idle = None;
        Some(window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parking_preserves_only_unused_credit() {
        let (mut b, _) = FirstBudget::new(10, 1_000_000_000, 10, 100).unwrap();
        assert_eq!(b.idle(9), None);
        b.idle(18).unwrap();
        assert_eq!(b.idle(19), None);
        assert_eq!(
            b.resume_after_idle(60),
            Some(Window {
                ready: 60,
                expires: 62
            })
        );
        b.idle(63).unwrap();
        assert_eq!(
            b.resume_after_idle(65),
            Some(Window {
                ready: 110,
                expires: 119
            })
        );
        b.idle(111).unwrap();
        assert_eq!(
            b.resume_after_idle(216),
            Some(Window {
                ready: 216,
                expires: 226
            })
        );
    }

    #[test]
    fn idle_does_not_reset_debt_or_roll_forward_unused_time() {
        let (mut b, _) = FirstBudget::new(0, 1_000_000_000, 10, 100).unwrap();
        assert_eq!(b.resume_after_idle(1), None);
        b.preempt_for_idle(13).unwrap();
        assert_eq!(b.resume_after_idle(12), None);
        assert_eq!(
            b.resume_after_idle(105),
            Some(Window {
                ready: 105,
                expires: 112
            })
        );
        assert_eq!(b.resume_after_idle(110), None);
        b.preempt_for_idle(112).unwrap();
        assert_eq!(
            b.resume_after_idle(496),
            Some(Window {
                ready: 496,
                expires: 500
            })
        );
        b.preempt_for_idle(500).unwrap();
        assert_eq!(
            b.resume_after_idle(600),
            Some(Window {
                ready: 600,
                expires: 610
            })
        );
        b.preempt_for_idle(610).unwrap();
        assert_eq!(b.resume_after_idle(u64::MAX), None);
        assert_eq!(
            b.resume_after_idle(611),
            Some(Window {
                ready: 700,
                expires: 710
            })
        );
    }

    #[test]
    fn normal_expiry_cannot_replay_as_idle() {
        let (mut b, _) = FirstBudget::new(0, 1_000_000_000, 10, 100).unwrap();
        b.preempt(10).unwrap();
        assert_eq!(b.resume_after_idle(20), None);
        b.preempt_for_idle(110).unwrap();
        assert_eq!(b.preempt(210), None);
        assert_eq!(b.preempt_for_idle(210), None);
        assert_eq!(
            b.resume_after_idle(211),
            Some(Window {
                ready: 211,
                expires: 221
            })
        );
    }

    #[test]
    fn late_preemption_charges_the_next_period() {
        let (mut budget, expiry) = FirstBudget::new(1, 10_000_000, 1_000_000, 10_000_000).unwrap();
        assert_eq!(expiry, 10_001);
        assert_eq!(budget.preempt(10_000), None);
        assert_eq!(
            budget.preempt(12_501),
            Some(Window {
                ready: 100_001,
                expires: 107_501
            })
        );
        assert_eq!(
            budget.preempt(132_501),
            Some(Window {
                ready: 400_001,
                expires: 405_001
            })
        );
    }

    #[test]
    fn fractional_targets_round_up_without_losing_debt() {
        let (mut budget, expiry) = FirstBudget::new(0, 3, 500_000_000, 1_000_000_000).unwrap();
        assert_eq!(expiry, 2);
        assert_eq!(
            budget.preempt(2),
            Some(Window {
                ready: 3,
                expires: 4
            })
        );
        assert_eq!(
            budget.preempt(4),
            Some(Window {
                ready: 6,
                expires: 8
            })
        );
    }

    #[test]
    fn invalid_or_unrepresentable_periods_stop() {
        assert!(FirstBudget::new(0, 1, 0, 1).is_none());
        assert!(FirstBudget::new(0, 1, 2, 1).is_none());
        assert!(FirstBudget::new(u64::MAX, 1, 1, 1).is_none());
        let (mut budget, _) = FirstBudget::new(0, u64::MAX, 1, u64::MAX).unwrap();
        assert!(budget.preempt(u64::MAX).is_none());
    }
}
