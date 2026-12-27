//! POLICY tracks successful writes by the signed storage cursor. Derive the
//! journal header and zeroed commit slot from the contiguous staged extent.
//! An accepted write reserves its page until join. Only the next successful
//! flush receipt can arm a new loan. No arbitrary DMA offset is accepted.
const PAGE: u64 = 4096;
#[derive(Default)]
pub(super) struct Proof {
    first: u64,
    end: u64,
    flush: u64,
    written: bool,
    armed: bool,
    home: Option<u64>,
    homes_started: bool,
}
impl Proof {
    fn expected(&self, phase: u64) -> Option<u64> {
        match phase {
            2 | 5 => self.first.checked_sub(PAGE),
            3 => self.end.checked_sub(PAGE),
            _ => None,
        }
    }
    pub(super) fn record(&mut self, volume: u64, offset: u64, length: u64) -> bool {
        let Some(end) = offset.checked_add(length) else {
            return false;
        };
        if length == 0 || (length | offset) % PAGE != 0 || end > volume {
            return false;
        }
        if self.flush == 3 {
            if self.homes_started {
                return false;
            }
            let start = self.first - PAGE;
            return end <= start || offset.saturating_sub(start) >= 4096 * PAGE;
        }
        if self.flush != 0 {
            // Synchronous writes can follow an inline flush or an opt-out.
            if self.armed
                || self.written
                || length != PAGE
                || self.expected(self.flush + 1) != Some(offset)
            {
                return false;
            }
            self.written = true;
        } else if offset == 0 {
            return self.first == 0 && length == PAGE;
        } else {
            if self.first == 0 {
                if offset <= PAGE || volume - (offset - PAGE) < 4096 * PAGE {
                    return false;
                }
                self.first = offset;
            } else if self.end != offset {
                return false;
            }
            self.end = end;
        }
        true
    }
    pub(super) fn arm_homes(&mut self) -> bool {
        if self.flush != 3 || self.armed || self.written || self.homes_started {
            return false;
        }
        self.homes_started = true;
        self.home = Some(0);
        true
    }
    // Block zero is mandatory. Reconstruct every following extent from
    // the frozen bitmap in ascending order, skipping holes only once.
    pub(super) fn take_home(&mut self, bits: &[u8], offset: u64, length: u64) -> bool {
        let pages = bits.len() as u64 * 8;
        let Some(end) = offset.checked_add(length) else {
            return false;
        };
        if self.flush != 3
            || self.home != Some(offset / PAGE)
            || (length | offset) % PAGE != 0
            || length == 0
            || length > 4 << 20
            || end / PAGE > pages
        {
            return false;
        }
        let start = self.first - PAGE;
        if end > start && offset.saturating_sub(start) < 4096 * PAGE {
            return false;
        }
        let dirty = |i: u64| bits[(i / 8) as usize] & (1 << (i % 8)) != 0;
        let mut next = end / PAGE;
        if !(offset / PAGE..next).all(|i| i == 0 || dirty(i))
            || (length < 4 << 20 && next < pages && dirty(next))
        {
            return false;
        }
        while next < pages && !dirty(next) {
            next += if next % 8 == 0 && bits[(next / 8) as usize] == 0 {
                8
            } else {
                1
            };
        }
        self.home = (next < pages).then_some(next);
        true
    }
    pub(super) fn seal(&mut self, phase: u64) -> bool {
        if self.home.is_some()
            || phase != self.flush + 1
            || phase > 5
            || self.armed
            || (phase == 1 && !(3 * PAGE..4096 * PAGE).contains(&(self.end - self.first)))
            || (self.expected(phase).is_some() && !self.written)
        {
            return false;
        }
        self.flush = phase;
        self.written = false;
        true
    }
    pub(super) fn arm(&mut self, phase: u64) -> bool {
        if self.armed || self.written || self.flush + 1 != phase || self.expected(phase).is_none() {
            return false;
        }
        self.armed = true;
        true
    }
    pub(super) fn take(&mut self, phase: u64, offset: u64) -> bool {
        self.written = core::mem::take(&mut self.armed)
            && self.flush + 1 == phase
            && self.expected(phase) == Some(offset);
        self.written
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_pages_and_inline_fallback() {
        for n in [3, 4, 1024, 1025, 4095] {
            for mask in 0..8 {
                let mut p = Proof::default();
                let base = 11 * PAGE;
                let size = base + 4096 * PAGE;
                assert!(p.record(size, 0, PAGE));
                let mut wrote = 0;
                while wrote < n {
                    let len = (n - wrote).min(1024);
                    assert!(p.record(size, base + (wrote + 1) * PAGE, len * PAGE));
                    wrote += len;
                }
                assert!(!p.arm(2) && p.seal(1));
                for (bit, phase, offset) in [(1, 2, base), (2, 3, base + n * PAGE), (4, 5, base)] {
                    if phase == 5 {
                        assert!(!p.record(size, base, PAGE));
                        assert!(p.record(size, 0, PAGE));
                        assert!(p.seal(4));
                    }
                    assert!(!p.seal(phase));
                    if mask & bit == 0 {
                        assert!(p.record(size, offset, PAGE));
                    } else {
                        assert!(p.arm(phase) && p.take(phase, offset));
                        assert!(!p.arm(phase));
                    }
                    assert!(p.seal(phase));
                }
            }
        }
    }
    #[test]
    fn home_order_and_bounds() {
        let mut p = Proof {
            first: 2049 * PAGE,
            flush: 3,
            ..Default::default()
        };
        let mut bits = [0u8; 1024];
        bits[0] = 2;
        bits[8..137].fill(255);
        bits[1023] = 128;
        assert!(!p.take_home(&bits, 0, PAGE));
        assert!(p.arm_homes() && !p.arm_homes());
        for (off, n) in [
            (0, 0),
            (0, 1),
            (0, PAGE),
            (0, 3 * PAGE),
            (1, PAGE),
            (64 * PAGE, PAGE),
            (0, u64::MAX),
        ] {
            assert!(!p.take_home(&bits, off, n));
        }
        assert!(p.take_home(&bits, 0, 2 * PAGE));
        assert!(!p.take_home(&bits, 0, 2 * PAGE));
        assert!(!p.take_home(&bits, 64 * PAGE, 1032 * PAGE));
        assert!(p.take_home(&bits, 64 * PAGE, 1024 * PAGE));
        assert!(!p.seal(4));
        assert!(p.take_home(&bits, 1088 * PAGE, 8 * PAGE));
        assert!(!p.take_home(&bits, 8191 * PAGE, 2 * PAGE));
        assert!(p.take_home(&bits, 8191 * PAGE, PAGE));
        assert!(!p.take_home(&bits, 8191 * PAGE, PAGE));
        assert!(!p.record(8192 * PAGE, 0, PAGE));
        assert!(!p.arm_homes() && p.seal(4));
        let mut p = Proof {
            first: 2049 * PAGE,
            flush: 3,
            ..Default::default()
        };
        let mut bits = [0u8; 1024];
        bits[256] = 1;
        assert!(p.arm_homes() && p.take_home(&bits, 0, PAGE));
        assert!(!p.take_home(&bits, 2048 * PAGE, PAGE) && !p.seal(4));
    }
    #[test]
    fn invalid_chain() {
        let mut p = Proof::default();
        let size = PAGE * 4098;
        assert!(!p.record(size, u64::MAX, PAGE));
        assert!(!p.record(size, size, PAGE));
        assert!(!p.record(size, 7, PAGE));
        assert!(p.record(size, PAGE * 2, PAGE * 2));
        assert!(!p.seal(1));
        assert!(!p.record(size, PAGE * 5, PAGE));
        assert!(p.record(size, PAGE * 4, PAGE));
        assert!(p.seal(1));
        assert!(!p.record(size, PAGE * 2, PAGE));
        assert!(p.record(size, PAGE, PAGE));
        assert!(p.seal(2));
        assert!(p.arm(3) && !p.take(3, PAGE * 3) && !p.take(3, PAGE * 4));
    }
}
