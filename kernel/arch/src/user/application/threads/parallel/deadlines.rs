//! Per-thread wake deadlines. The service gate serializes updates.
//! ClockScale rounds a monotonic nanosecond deadline upward before entry.
//! u64::MAX means unarmed; zero requests service polling.
pub(super) struct Deadlines {
    at: [u64; 64],
    exact: u64,
    scan: u64,
    next_scan: u64,
}
impl Deadlines {
    pub(super) const fn new() -> Self {
        Self {
            at: [u64::MAX; 64],
            exact: 0,
            scan: 0,
            next_scan: 0,
        }
    }
    pub(super) fn set(&mut self, index: usize, at: u64) {
        let bit = 1u64 << index;
        self.at[index] = at;
        self.exact &= !bit;
        self.scan &= !bit;
        match at {
            0 => self.scan |= bit,
            u64::MAX => (),
            _ => self.exact |= bit,
        }
        if self.scan == 0 {
            self.next_scan = 0;
        }
    }
    pub(super) fn next(&self) -> u64 {
        let mut earliest = if self.scan == 0 {
            u64::MAX
        } else {
            self.next_scan
        };
        let mut bits = self.exact;
        while bits != 0 {
            earliest = earliest.min(self.at[bits.trailing_zeros() as usize]);
            bits &= bits - 1;
        }
        earliest
    }
    pub(super) fn due(&mut self, now: u64, interval: u64) -> u64 {
        let mut due = 0;
        if self.scan != 0 && self.next_scan <= now {
            due = self.scan;
            self.next_scan = now.saturating_add(interval);
        }
        // Leave exact entries armed until their live reply is settled or
        // withdrawn. The caller can install a new deadline on that slot.
        let mut bits = self.exact;
        while bits != 0 {
            let index = bits.trailing_zeros();
            if self.at[index as usize] <= now {
                due |= 1u64 << index;
            }
            bits &= bits - 1;
        }
        due
    }
}
