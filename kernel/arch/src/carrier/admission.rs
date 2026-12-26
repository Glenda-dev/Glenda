//! Before a fresh ordinary permit, give a due first-subject interrupt a
//! bounded opportunity to run. Never advance or reprogram the calendar here.
#[derive(Clone, Copy)]
pub(super) struct Stamp {
    pub now: u64,
    pub end: u64,
    pub overdue: u64,
}

pub(super) fn sample(
    mut read: impl FnMut() -> Option<(u64, u64)>,
    mut service: impl FnMut(),
) -> Option<Stamp> {
    let (mut now, mut end) = read()?;
    let overdue = now.saturating_sub(end);
    // Fail closed on a lost IRQ, a frozen counter or repeated late windows.
    // A real IRQ itself observes the existing FirstBudget replenishment wait.
    for _ in 0..64 {
        if now < end {
            return Some(Stamp { now, end, overdue });
        }
        service();
        (now, end) = read()?;
    }
    (now < end).then_some(Stamp { now, end, overdue })
}
