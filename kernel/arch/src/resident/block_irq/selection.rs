//! Pure runtime admission. No plans or global state are touched during parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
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
                    continue;
                }
            };
            if slot.replace(value).is_some() {
                return Err("duplicate block runtime option");
            }
        }
        let mode = match runtime {
            None => None,
            Some("auto") => Some(Mode::Auto),
            Some("local") => Some(Mode::Local),
            Some("worker") => Some(Mode::Worker),
            Some("async") => Some(Mode::Async),
            _ => return Err("invalid runtime IRQ selection"),
        };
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
            writeback: writeback.is_some(),
            refill: refill.is_some(),
            trace: trace.is_some(),
        }))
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
