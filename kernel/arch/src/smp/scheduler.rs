//! The registration gateway runs only in the verified initial subject.
//! Hardware presence is distinct from an acknowledged online transition.
//! No ordinary scheduling permission is created by observing that state.
pub(super) mod control;
pub(crate) mod window;
use super::{ACK, BootInfo, MAX_CPUS, ONLINE, QUIESCENT, fail, log, machine};
use core::sync::atomic::{
    AtomicBool,
    Ordering::{AcqRel, Acquire, Release},
};
use glenda_core::{
    cspace::Space,
    invoke::{DENIED, INVOKE, Reply, Request, UNSUPPORTED},
};

pub(super) const STARTING: u8 = 6;
static INITIAL_CALLER: AtomicBool = AtomicBool::new(false);

pub(crate) struct Initial(());
impl Initial {
    pub(crate) fn enter() -> Self {
        if INITIAL_CALLER.swap(true, AcqRel) {
            fail("nested scheduler bootstrap")
        }
        Self(())
    }
}
impl Drop for Initial {
    fn drop(&mut self) {
        INITIAL_CALLER.store(false, Release);
    }
}

// Each architecture reserves the three result registers on the invoking
// subject's current stack. A secondary executing at the same time cannot
// borrow first-subject authority just because bootstrap is still open.
pub(crate) fn invoke(boot: &BootInfo<'_>, space: &mut Space<256>, r: Request, slot: u64) -> Reply {
    let stack = boot.first_stack();
    if !INITIAL_CALLER.load(Acquire) || slot & 7 != 0 || slot < stack.start || slot > stack.end - 24
    {
        return Reply::error(DENIED);
    }
    let cpu = match boot.resolve_scheduler(space, r) {
        Ok(c) => c,
        Err(e) => return Reply::error(e),
    };
    let index = cpu.index as usize;
    #[cfg(target_arch = "aarch64")]
    if super::hosted::selected(index) {
        return Reply::error(glenda_core::cspace::BUSY);
    }
    if r.method <= 0x415 {
        return window::invoke(boot, space, r, cpu.index).unwrap_or_else(Reply::error);
    }
    if let Some(reply) = control::invoke(index, space, r) {
        return reply;
    }
    if r.method != 0x417 {
        return Reply::error(UNSUPPORTED);
    }
    if cpu.flags & 1 != 0 {
        return Reply(0, 1, 1);
    }
    match ACK[index].load(Acquire) {
        0 => Reply(0, 1, 0),
        STARTING | ONLINE => Reply(0, 1, 2),
        QUIESCENT => Reply(0, 2, 1),
        _ => Reply::error(glenda_core::cspace::BUSY),
    }
}

/// Only the authenticated bootstrap continuation calls this function.
/// No launch, user entry or carrier execution occurs inside it.
pub(crate) fn verify(boot: &BootInfo<'_>, entry: u64, handles: &[u64; MAX_CPUS], started: bool) {
    let mut online = 0;
    for c in boot.cpus() {
        let h = handles[c.index as usize];
        let expected = if c.flags & 1 != 0 {
            Reply(0, 1, 1)
        } else if started && c.flags == 2 {
            Reply(0, control::epoch(c.index as usize).unwrap_or(2), 1)
        } else {
            Reply(0, 1, 0)
        };
        let actual = machine::invoke(entry, INVOKE, h, 0x417, [0; 4]);
        if actual != expected {
            fail("CpuInfo boot state")
        }
        online += actual.2;
    }
    if machine::invoke(entry, INVOKE, glenda_core::invoke::SPACE, 0x417, [0; 4])
        != Reply::error(DENIED)
    {
        fail("CpuInfo requires SCHED");
    }
    log(format_args!(
        "GLENDA:CPU_INFO started={} online={online} total={}",
        u8::from(started),
        boot.cpu_count()
    ));
}
