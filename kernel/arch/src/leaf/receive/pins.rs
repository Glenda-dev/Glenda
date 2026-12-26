//! External registrations survive the task. Only integer receipts cross unload.
use super::*;
use glenda_go_runtime::lifecycle::{Callback, LayoutReader};

#[derive(Clone, Copy)]
pub(super) struct Held {
    reader: LayoutReader,
    pub(super) callback: Callback,
    stale: usize,
}

fn count<const N: usize>(checks: [bool; N]) -> usize {
    let total = checks.into_iter().filter(|v| *v).count();
    require(total == N);
    total
}

pub(super) fn closed(e: &mut Executor<'_, 2>, wait: Wait) -> usize {
    count([
        e.spawn() == Err(Error::State),
        e.hold_layout() == Err(Error::State),
        e.register_callback(wait) == Err(Error::State),
    ])
}

impl Held {
    fn reject(&self, e: &mut Executor<'_, 2>) -> usize {
        count([
            e.read_layout(self.reader) == Err(Error::Stale),
            e.release_layout(self.reader) == Err(Error::Stale),
            e.resume_callback(self.callback, |_, _, _| fail("Go stale callback"))
                == Err(Error::Stale),
            e.unregister_callback(self.callback) == Err(Error::Stale),
        ])
    }

    pub(super) fn acquire(e: &mut Executor<'_, 2>, wait: Wait, old: Option<&Retired>) -> Self {
        let reader = e.hold_layout().unwrap();
        let callback = e.register_callback(wait).unwrap();
        let stale = old.map_or(0, |old| old.pins.reject(e));
        Self {
            reader,
            callback,
            stale,
        }
    }

    // While the second wait is Ready, a callback for the first wait
    // must not steal the new result even though its registration is live.
    pub(super) fn reject_replay(self, e: &mut Executor<'_, 2>) -> usize {
        count([
            e.resume_callback(self.callback, |_, _, _| fail("Go callback replay"))
                == Err(Error::Stale),
        ])
    }

    pub(super) fn finish(self, e: &mut Executor<'_, 2>, retired: &Retired, replay: usize) {
        require(replay == 1);
        let generation = retired.generation;
        require(
            e.tasks_drained()
                && e.phase(retired.task) == Err(Error::Stale)
                && e.roots(&mut []).unwrap().is_empty(),
        );
        require(e.retire() == Err(Error::State));
        let layout = e.read_layout(self.reader).unwrap();
        require(layout.bytes == 32 && layout.pointer_bytes == 32 && layout.bitmap == 9);
        let remaining = if generation.is_multiple_of(2) {
            e.release_layout(self.reader).unwrap();
            require(e.retire() == Err(Error::State));
            e.unregister_callback(self.callback).unwrap();
            "callback"
        } else {
            e.unregister_callback(self.callback).unwrap();
            require(e.retire() == Err(Error::State));
            require(e.read_layout(self.reader) == Ok(layout));
            e.release_layout(self.reader).unwrap();
            "reader"
        };
        let rejected = self.reject(e);
        let denied = closed(e, retired.wait);
        require(e.retire() == Ok(()) && e.retire() == Err(Error::Stale));
        log(format_args!(
            "GLENDA:GO_PINS generation={generation} bytes={} pointer_bytes={} bitmap={} replay_reject={replay} admission_reject={denied} busy={remaining} released_reject={rejected} previous_reject={}",
            layout.bytes, layout.pointer_bytes, layout.bitmap, self.stale
        ));
    }
}
