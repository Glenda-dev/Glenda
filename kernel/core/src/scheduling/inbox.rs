//! Optional coalesced kick per CPU. For ordinary wakes only. Preemption,
//! TLB barriers and shutdown must use an independent urgent path.
use super::*;
use core::sync::atomic::AtomicBool;

#[derive(Default)]
pub struct Inbox(AtomicBool);
impl Inbox {
    pub const fn new() -> Self {
        Self(AtomicBool::new(false))
    }
    /// Update the object first. Only the first writer requests an IPI.
    /// The caller resolves the protected owner under its guard and redirects
    /// if it changed. The accumulating fact never resides solely in an IPI.
    pub fn post(&self, key: &Identity) -> Result<bool> {
        key.post()?;
        Ok(!self.0.swap(true, AcqRel))
    }
    pub fn pending(&self) -> bool {
        self.0.load(Acquire)
    }
}
impl<const N: usize, const T: usize, const B: usize> Cpu<'_, N, T, B> {
    /// Bounded pass. Return true to repeat before sleeping. An arriving
    /// post after the recheck sees the clear and sends another kick.
    pub fn drain_inbox<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        inbox: &Inbox,
        now: u64,
    ) -> Result<bool> {
        self.runnable()?;
        self.executor(c)?;
        self.time(now)?;
        inbox.0.swap(false, AcqRel);
        for i in 0..T {
            let Some(t) = self.threads[i].as_ref() else {
                continue;
            };
            if t.state == State::Blocked
                && t.key.wakes.load(Acquire) != t.consumed
                && let Err(e) = self.wake(c, t.key.oid, t.seq, now)
            {
                inbox.0.store(true, Release);
                return Err(e);
            }
        }
        Ok(inbox.pending())
    }
}
