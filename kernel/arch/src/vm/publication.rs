//! Code publication scoped to one edit of a detached user root.
//! RV64 fence.i covers the whole local instruction stream.
//! One valid alias suffices on this target. Never use this for AArch64,
//! which must clean each distinct physical alias before publication.

use crate::{machine, paging::PAGE};

#[derive(Default)]
pub(super) struct Publication {
    first: Option<u64>,
}

impl Publication {
    pub(super) fn stage(&mut self, alias: u64) {
        self.first.get_or_insert(alias);
    }
}

impl Drop for Publication {
    fn drop(&mut self) {
        // Also publish any installed prefix on a fallible leaf-table edit.
        // No user root may be activated before this scope ends.
        if let Some(alias) = self.first {
            machine::publish_code(alias, PAGE);
        }
    }
}
