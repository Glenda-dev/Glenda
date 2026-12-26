//! Decide ownership of one expired timer while the boot CPU masks IF.
//! Cancellation never acknowledges an interrupt. A latched vector wins,
//! including one that arrived while the source was being stopped.
pub(super) fn cancel_due(
    now: u64,
    end: u64,
    armed: u64,
    budget_enabled: bool,
    mut pending: impl FnMut() -> bool,
    cancel: impl FnOnce() -> Result<(), &'static str>,
) -> Result<bool, &'static str> {
    if budget_enabled || end == 0 || end != armed || now < end || pending() {
        return Ok(false);
    }
    cancel()?;
    Ok(!pending())
}
