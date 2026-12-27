//! Native ReadClock placement and per-lane costs. Placement never supplies
//! the clock value or authority. Both paths use the same sender endpoint.
pub(super) fn local(args: &str, go: bool, standalone: bool) -> Result<bool, &'static str> {
    let mut configured = None;
    for value in args
        .split_ascii_whitespace()
        .filter_map(|v| v.strip_prefix("glenda.native.clock="))
    {
        if configured.is_some() {
            return Err("duplicate Native clock policy");
        }
        configured = Some(match value {
            "local" => true,
            "gate" => false,
            _ => return Err("invalid Native clock policy"),
        });
    }
    // Managed applications can use a successful 0407 as a stop point.
    // They must pass through dispatch_inner even if later admitted to SMP.
    Ok(configured.unwrap_or(false) && (!go || standalone))
}

#[derive(Clone, Copy)]
pub(super) struct Costs {
    pub(super) local: u64,
    pub(super) errors: u64,
    pub(super) ticks: u64,
    pub(super) gate: u64,
    pub(super) wait: u64,
    pub(super) hold: u64,
}

impl Costs {
    pub(super) const ZERO: Self = Self {
        local: 0,
        errors: 0,
        ticks: 0,
        gate: 0,
        wait: 0,
        hold: 0,
    };

    pub(super) fn returned(&mut self, ticks: u64, failed: bool) {
        self.local += 1;
        self.ticks += ticks;
        self.errors += u64::from(failed);
    }
    pub(super) fn gated(&mut self, wait: u64, hold: u64) {
        self.gate += 1;
        self.wait += wait;
        self.hold += hold;
    }
}
