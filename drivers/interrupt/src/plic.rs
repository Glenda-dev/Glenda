//! One exclusive, temporary PLIC route. No source is claimed until the
//! supervisor context is known to have no other enabled lines.
type Result<T> = core::result::Result<T, &'static str>;
pub trait Registers {
    fn priority(&self, id: u32) -> u32;
    fn set_priority(&self, id: u32, value: u32);
    fn enable(&self, word: u32) -> u32;
    fn set_enable(&self, word: u32, value: u32);
    fn threshold(&self) -> u32;
    fn set_threshold(&self, value: u32);
    fn claim(&self) -> u32;
    fn complete(&self, id: u32);
    fn fence(&self);
}
pub struct Route<R: Registers> {
    registers: R,
    id: u32,
    priority: u32,
    threshold: u32,
}

impl<R: Registers> Route<R> {
    pub fn bind(registers: R, ndev: u32, id: u32) -> Result<Self> {
        if !(1..=1023).contains(&ndev) || !(1..=ndev).contains(&id) {
            return Err("invalid PLIC line");
        }
        if (0..=ndev / 32).any(|w| registers.enable(w) != 0) {
            return Err("PLIC context busy");
        }
        let priority = registers.priority(id);
        let threshold = registers.threshold();
        let route = Self {
            registers,
            id,
            priority,
            threshold,
        };
        let r = &route.registers;
        r.set_priority(id, 1);
        r.set_threshold(0);
        r.fence();
        r.set_enable(id / 32, 1 << (id % 32));
        r.fence();
        if r.priority(id) != 1 || r.threshold() != 0 || r.enable(id / 32) != 1 << (id % 32) {
            return Err("PLIC route not writable");
        }
        Ok(route)
    }
    /// Complete only after the device owner has acknowledged its own status.
    /// A level-triggered source can otherwise immediately reassert.
    pub fn service(&mut self, ack: impl FnOnce() -> Result<bool>) -> Result<bool> {
        let id = self.registers.claim();
        if id == 0 {
            return Ok(false);
        }
        self.registers.fence();
        let result = if id == self.id {
            ack()
        } else {
            Err("unexpected PLIC source")
        };
        self.registers.fence();
        self.registers.complete(id);
        self.registers.fence();
        result
    }
}
impl<R: Registers> Drop for Route<R> {
    fn drop(&mut self) {
        self.registers.set_enable(self.id / 32, 0);
        self.registers.fence();
        self.registers.set_priority(self.id, self.priority);
        self.registers.set_threshold(self.threshold);
        self.registers.fence();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    #[derive(Default)]
    struct Mock {
        priority: Cell<u32>,
        enable: Cell<u32>,
        threshold: Cell<u32>,
        pending: Cell<u32>,
        done: Cell<u32>,
    }
    impl Registers for &Mock {
        fn priority(&self, _: u32) -> u32 {
            self.priority.get()
        }
        fn set_priority(&self, _: u32, v: u32) {
            self.priority.set(v)
        }
        fn enable(&self, w: u32) -> u32 {
            if w == 1 { self.enable.get() } else { 0 }
        }
        fn set_enable(&self, w: u32, v: u32) {
            assert_eq!(w, 1);
            self.enable.set(v)
        }
        fn threshold(&self) -> u32 {
            self.threshold.get()
        }
        fn set_threshold(&self, v: u32) {
            self.threshold.set(v)
        }
        fn claim(&self) -> u32 {
            self.pending.take()
        }
        fn complete(&self, id: u32) {
            self.done.set(id)
        }
        fn fence(&self) {}
    }
    #[test]
    fn claim_ack_complete_and_restore() {
        let m = Mock::default();
        m.threshold.set(3);
        m.priority.set(2);
        let mut r = Route::bind(&m, 95, 37).unwrap();
        assert_eq!(m.enable.get(), 32);
        assert_eq!(r.service(|| panic!()), Ok(false));
        m.pending.set(37);
        assert_eq!(
            r.service(|| {
                assert_eq!(m.done.get(), 0);
                Ok(true)
            }),
            Ok(true)
        );
        assert_eq!(m.done.take(), 37);
        m.pending.set(37);
        assert!(r.service(|| Err("device retired")).is_err());
        assert_eq!(m.done.take(), 37);
        drop(r);
        assert_eq!(
            (m.enable.get(), m.priority.get(), m.threshold.get()),
            (0, 2, 3)
        );
    }
    #[test]
    fn invalid_or_shared_route() {
        let m = Mock::default();
        for id in [0, 96, u32::MAX] {
            assert!(Route::bind(&m, 95, id).is_err())
        }
        m.enable.set(128);
        assert!(Route::bind(&m, 95, 37).is_err());
        assert_eq!(m.enable.get(), 128);
        m.enable.set(0);
        let mut r = Route::bind(&m, 95, 37).unwrap();
        m.pending.set(39);
        assert!(r.service(|| panic!()).is_err());
        assert_eq!(m.done.get(), 39);
    }
}
