//! One stopped KHI CPU. The supervisor owns the local event source and
//! the parked continuation separately. Neither handle enters guest RAM.
use super::*;
use core::sync::atomic::{AtomicU64, Ordering};
use glenda_core::{
    cspace::{AGAIN, Space},
    invoke::TIMEOUT,
    ipc::{Notification, Wait},
};

static NEXT: AtomicU64 = AtomicU64::new(0x4b48_0000_0000_0000);
const SIGNAL: u64 = 1;
const WAIT: u64 = 2;
const EVENT: u64 = 1;
const RECALL: u64 = 2;

pub(super) enum Step<'a> {
    Poll(&'a mut [u64; 16]),
    Recall,
}

// Dedicated scheduler roots for exactly one monitor lifetime. In particular
// a subsequent Idle starts from the sequence left by its predecessor.
pub(super) struct Lane {
    space: Space<2>,
    notification: Notification<1>,
}

impl Lane {
    pub(super) fn install() -> Result<Self> {
        // Local, paired roots under this supervisor's actual partition.
        let oid = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| "KHI idle id")?;
        let mut space = Space::<2>::new(INITIAL.lock().partition());
        space
            .install(SIGNAL, oid, 7, 1 << 12, true)
            .map_err(|_| "KHI idle signal grant")?;
        space
            .install(WAIT, oid, 7, 1 << 13, true)
            .map_err(|_| "KHI idle wait grant")?;
        Ok(Self {
            space,
            notification: Notification::<1>::new(oid),
        })
    }
    // Snapshot the actual local sequence before sampling the service again.
    // An IRQ or cancellation cannot be inferred from the number of bells.
    pub(super) fn park(
        &mut self,
        frame: &mut [u64; 16],
        hz: u64,
        mut service: impl FnMut(Step<'_>) -> Result<()>,
    ) -> Result<()> {
        if frame[10] != 2 {
            return Ok(());
        }
        if frame[1] != 0 || frame[2] != 0 || frame[4] == 0 || hz == 0 {
            return Err("KHI idle intent");
        }
        let observed = frame[3];
        let deadline = frame[4];
        let space = &self.space;
        let notification = &mut self.notification;
        let original = notification
            .peek(space, WAIT)
            .map_err(|_| "KHI idle original")?
            .2;
        let mut ticket = None;
        let mut slept = false;
        let mut recall_at = None;
        let quantum = hz.div_ceil(1000);
        let disposition = loop {
            let mut w = [0u64; 16];
            w[0] = 3;
            service(Step::Poll(&mut w))?;
            if w[0] != 0 || w[3] == 0 || w[4] != 1 || w[7] != 0 {
                return Err("KHI idle generation");
            }
            let now = w[13];
            let changed = w[3] != observed || w[5] != 0;
            let recall = !changed && recall_at.is_some_and(|due| now >= due);
            if recall {
                service(Step::Recall)?;
            }
            if changed || recall {
                notification
                    .signal(
                        space,
                        SIGNAL,
                        EVENT | RECALL,
                        if recall { RECALL } else { EVENT },
                    )
                    .map_err(|_| "KHI idle signal")?;
            }
            if let Some(t) = ticket {
                match notification.resume(t, now, false) {
                    Err(AGAIN) if !changed && !recall => {}
                    Ok(r) if r.0 == TIMEOUT && now >= deadline => break "deadline",
                    Ok(r) if r.0 == 0 && r.1 == EVENT && changed => break "event",
                    Ok(r) if r.0 == 0 && r.1 == RECALL && recall => break "recall",
                    _ => return Err("KHI idle settlement"),
                }
            } else {
                match notification.wait(space, WAIT, original, EVENT | RECALL, deadline, now) {
                    Ok(Wait::Ready(r)) if changed && r.1 == EVENT => break "before",
                    Ok(Wait::Sleeping(t)) => ticket = Some(t),
                    Err(TIMEOUT) => break "deadline",
                    _ => return Err("KHI idle registration"),
                }
                // Registration has committed. Poll *again* before any WFI.
                if deadline == u64::MAX && w[6] == u64::MAX {
                    recall_at = Some(now.checked_add(quantum).ok_or("KHI idle recall clock")?);
                }
                continue;
            }
            let next = deadline.min(w[6]).min(recall_at.unwrap_or(u64::MAX));
            let delta = next.saturating_sub(now).min(quantum);
            if delta == 0 {
                return Err("KHI idle stale clock");
            }
            let until = machine::ticks()
                .checked_add(delta)
                .ok_or("KHI idle clock")?;
            machine::arm_timer(until)?;
            machine::wait_until_timer(until)?;
            slept = true;
        };
        // The direct exit has now settled. The runner still performs the normal
        // HVC completion and yield, never the trapped WFI/090D operation.
        frame[10] = 1;
        let after = notification
            .peek(space, WAIT)
            .map_err(|_| "KHI idle completion")?;
        if after.1 != 0
            || after.2.checked_sub(original) != Some(u64::from(disposition != "deadline"))
        {
            return Err("KHI idle stranded notification");
        }
        log(format_args!(
            "GLENDA:KHI idle outcome={} registered={} slept={} original={} settled={}",
            disposition,
            ticket.is_some() as u8,
            slept as u8,
            original,
            after.2
        ));
        Ok(())
    }
}
