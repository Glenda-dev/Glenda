//! Exact, monotonic conversion from a validated platform tick rate.

use core::num::NonZeroU64;

const SECOND: u64 = 1_000_000_000;

/// Construct once per boot. Clocks with an integral nanosecond period
/// need only a saturating multiply on the normal read path.
#[derive(Clone, Copy)]
pub struct ClockScale {
    hz: NonZeroU64,
    period: Option<NonZeroU64>,
}

impl ClockScale {
    pub const fn new(frequency: u64) -> Option<Self> {
        let Some(hz) = NonZeroU64::new(frequency) else {
            return None;
        };
        let period = if SECOND.is_multiple_of(frequency) {
            NonZeroU64::new(SECOND / frequency)
        } else {
            None
        };
        Some(Self { hz, period })
    }

    pub const fn hz(self) -> u64 {
        self.hz.get()
    }

    /// Round elapsed time down and saturate instead of wrapping.
    #[inline]
    pub fn nanos(self, ticks: u64) -> u64 {
        if let Some(ns) = self.period {
            return ticks.saturating_mul(ns.get());
        }
        core::hint::cold_path();
        let ns = u128::from(ticks) * u128::from(SECOND) / u128::from(self.hz());
        ns.min(u128::from(u64::MAX)) as u64
    }

    /// Round a relative timer deadline up. Never fire early because of
    /// coarse timer granularity. A deadline beyond the counter saturates.
    #[inline]
    pub fn ticks_ceil(self, nanos: u64) -> u64 {
        if let Some(ns) = self.period {
            return nanos.div_ceil(ns.get());
        }
        core::hint::cold_path();
        let ticks = (u128::from(nanos) * u128::from(self.hz())).div_ceil(u128::from(SECOND));
        ticks.min(u128::from(u64::MAX)) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_rounding_and_saturation_match_full_width_arithmetic() {
        assert!(ClockScale::new(0).is_none());
        for hz in [
            1,
            3,
            10_000_000,
            24_000_000,
            62_500_000,
            SECOND,
            3 * SECOND,
            u64::MAX,
        ] {
            let clock = ClockScale::new(hz).unwrap();
            let h = u128::from(hz);
            let s = u128::from(SECOND);
            let top = u128::from(u64::MAX);
            let last = (top * h / s).min(top) as u64;
            for x in [
                0,
                1,
                15,
                16,
                17,
                99,
                100,
                101,
                hz - 1,
                hz,
                SECOND - 1,
                SECOND,
                SECOND + 1,
                last,
                last.saturating_add(1),
                u64::MAX,
            ] {
                let n = u128::from(x);
                assert_eq!(clock.nanos(x), (n * s / h).min(top) as u64);
                assert_eq!(clock.ticks_ceil(x), (n * h).div_ceil(s).min(top) as u64);
            }
        }
    }
}
