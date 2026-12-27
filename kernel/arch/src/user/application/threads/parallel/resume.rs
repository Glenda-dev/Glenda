//! Keep at most one completed local call on its current CPU when there
//! is no competing work. Never retain an uncommitted service request.
use core::sync::atomic::{AtomicUsize, Ordering::SeqCst};

pub(super) fn enabled(args: &str, standalone: bool, hint: bool) -> Result<bool, &'static str> {
    let mut configured = None;
    for arg in args.split_ascii_whitespace() {
        if let Some(value) = arg.strip_prefix("glenda.native.resume=") {
            if configured.is_some() {
                return Err("duplicate Native resume policy");
            }
            configured = Some(match value {
                "off" => false,
                "local" if standalone && !hint => true,
                "local" => return Err("Native resume requires standalone Go SMP and round wake"),
                _ => return Err("invalid Native resume policy"),
            });
        }
    }
    Ok(configured.unwrap_or(false))
}

// Only contended acquisitions write this cache line. Cover gaps between
// successive lock owners so a waiting service cannot lose to a local retry.
#[repr(align(128))]
pub(super) struct Waiters(AtomicUsize);
impl Waiters {
    pub(super) const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }
    pub(super) fn join(&self) -> Waiting<'_> {
        self.0.fetch_add(1, SeqCst);
        Waiting(self)
    }
}
pub(super) struct Waiting<'a>(&'a Waiters);
impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, SeqCst);
    }
}

#[derive(Clone, Copy)]
pub(super) struct Counts {
    pub(super) resumed: u64,
    pub(super) limit: u64,
    pub(super) ready: u64,
    pub(super) service: u64,
    pub(super) due: u64,
    pub(super) interrupted: u64,
}
impl Counts {
    pub(super) const ZERO: Self = Self {
        resumed: 0,
        limit: 0,
        ready: 0,
        service: 0,
        due: 0,
        interrupted: 0,
    };

    // Called once per eligible register return. The original reader
    // remains published; a later seal still kicks and joins this CPU.
    pub(super) fn allow(
        &mut self,
        used: bool,
        ready: bool,
        waiters: &Waiters,
        due: bool,
        interrupted: bool,
    ) -> bool {
        if used {
            self.limit += 1;
        } else if interrupted {
            self.interrupted += 1;
        } else if due {
            self.due += 1;
        } else if ready {
            self.ready += 1;
        } else if waiters.0.load(SeqCst) != 0 {
            self.service += 1;
        } else {
            self.resumed += 1;
            return true;
        }
        false
    }
}
