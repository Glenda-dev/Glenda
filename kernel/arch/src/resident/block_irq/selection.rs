//! Pure runtime admission. No plans or global state are touched during parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Poll,
    Auto,
    Local,
    Worker,
    Async,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Selection {
    pub(super) mode: Mode,
    pub(super) writeback: bool,
    pub(super) refill: bool,
    pub(super) trace: bool,
    commit: u64,
    cycle: bool,
    auto_writes: bool,
    omit: Option<usize>,
}

const ALL: u64 = (1 << 2) | (1 << 3) | (1 << 5);
impl Selection {
    pub(super) fn parse(text: &str, audit: bool) -> Result<Option<Self>, &'static str> {
        let mut runtime = None;
        let mut commit = None;
        let mut writeback = None;
        let mut refill = None;
        let mut trace = None;
        let mut cycle = false;
        let mut omit = None;
        for word in text.split_ascii_whitespace() {
            let (key, value) = word.split_once('=').unwrap_or((word, ""));
            let slot = match key {
                "glenda.blk.runtime" => &mut runtime,
                "glenda.blk.commit" => &mut commit,
                "glenda.blk.writeback" => &mut writeback,
                "glenda.blk.refill" => &mut refill,
                "glenda.blk.trace" => &mut trace,
                _ => {
                    cycle |= word.starts_with("glenda.cpu.cycle=");
                    // The scheduler separately validates membership and
                    // rejects repeated or malformed CPU selections.
                    if key == "glenda.cpu.offline" {
                        omit = value.parse().ok();
                    }
                    continue;
                }
            };
            if slot.replace(value).is_some() {
                return Err("duplicate block runtime option");
            }
        }
        let mode = match runtime {
            None => None,
            Some("poll") => Some(Mode::Poll),
            Some("auto") => Some(Mode::Auto),
            Some("local") => Some(Mode::Local),
            Some("worker") => Some(Mode::Worker),
            Some("async") => Some(Mode::Async),
            _ => return Err("invalid runtime IRQ selection"),
        };
        let auto_writes = commit.is_none();
        let commit = match commit {
            None | Some("off") => 0,
            Some("1" | "commit") => 1 << 3,
            Some("all") => ALL,
            _ => return Err("invalid journal write selection"),
        };
        if commit != 0 && mode != Some(Mode::Async) {
            return Err("requires async journal commit");
        }
        if writeback.is_some() && (writeback != Some("1") || mode != Some(Mode::Async)) {
            return Err("requires async writeback");
        }
        if refill.is_some() && (refill != Some("1") || commit != ALL) {
            return Err("requires all journal writes for async refill");
        }
        if trace.is_some() && (trace != Some("1") || !audit || (commit == 0 && writeback.is_none()))
        {
            return Err("requires audit and async journal writes");
        }
        if cycle && mode == Some(Mode::Async) {
            return Err("async volume unavailable during CPU cycle");
        }
        Ok(mode.map(|mode| Self {
            mode,
            commit,
            cycle,
            omit,
            auto_writes,
            writeback: writeback.is_some(),
            refill: refill.is_some(),
            trace: trace.is_some(),
        }))
    }

    /// Resolve Auto before admitting any IO. The input describes the
    /// logical CPU, local IRQ capability and forwarding-only capability.
    /// The firmware CPU must still have its own lane outside the session.
    pub(super) fn negotiate(
        mut self,
        fabric: bool,
        routes: impl Iterator<Item = (usize, bool, bool)>,
    ) -> (Self, usize) {
        let mut count = 0;
        let mut receivers = 0;
        let mut all_local = true;
        let mut routable = true;
        for (cpu, local, forward) in routes {
            all_local &= local;
            routable &= local || forward;
            if self.omit != Some(cpu) {
                count += 1;
                receivers += usize::from(local);
            }
        }
        if self.mode == Mode::Auto {
            let stable = count > 1 && !self.cycle && !fabric;
            self.mode = if stable && routable && receivers != 0 {
                if self.auto_writes {
                    self.commit = ALL;
                    self.writeback = true;
                    self.refill = true;
                }
                Mode::Async
            } else if all_local && receivers != 0 {
                Mode::Local
            } else {
                Mode::Poll
            };
        }
        (self, count)
    }

    pub(super) fn remote(&self) -> bool {
        matches!(self.mode, Mode::Worker | Mode::Async)
    }

    // CPUs without a local lane may only forward in a stable domain.
    pub(super) fn forward(&self) -> bool {
        self.remote() && !self.cycle
    }

    pub(super) fn track_writes(&self) -> bool {
        self.commit != 0 || self.writeback
    }

    pub(super) fn may_write(&self, phase: u64) -> bool {
        phase < 64 && self.commit & (1 << phase) != 0
    }
}
