//! Web continuations occupy the same logical PID/TID slots at each node.
//! Only the controller runs while a stop witness is being created or used.
use super::*;

pub(in super::super) fn pause(tid: u64) -> bool {
    if current() != tid || !(2..=5).contains(&tid) {
        return false;
    }
    let mut t = thread(tid);
    if t.state != STARTED
        || t.pending != 0
        || t.signal.is_some()
        || t.task != tid.min(3)
        || t.info[0] != tid
    {
        return false;
    }
    t.state = SUSPENDED;
    true
}

fn stopped(tid: u64) -> Result<MutexGuard<'static, Thread>> {
    if current() != 1 || !(2..=5).contains(&tid) {
        return Err("web stop owner");
    }
    let t = thread(tid);
    if t.task != tid.min(3)
        || t.info[0] != tid
        || t.state != SUSPENDED
        || t.pending != 0
        || t.signal.is_some()
    {
        return Err("web thread not stopped");
    }
    Ok(t)
}

pub(in super::super) fn info(tid: u64) -> Result<[u64; 8]> {
    Ok(stopped(tid)?.info)
}
pub(in super::super) fn capture(tid: u64) -> Result<Frame> {
    Ok(stopped(tid)?.frame)
}
pub(in super::super) fn stage(tid: u64, frame: Frame) -> Result<()> {
    stopped(tid)?.frame = frame;
    Ok(())
}
pub(in super::super) fn release(tid: u64) -> Result<()> {
    stopped(tid)?.state = STARTED;
    Ok(())
}

pub(in super::super) fn retire(tid: u64) -> Result<()> {
    stopped(tid)?.state = REAPED;
    *endpoint(tid) = None;
    Ok(())
}

pub(in super::super) fn target(tid: u64, info: [u64; 8], mapping: Mapping) -> Result<()> {
    if current() != 1
        || !(3..=5).contains(&tid)
        || LAST.load(Ordering::Acquire) != tid - 1
        || info[0] != tid
    {
        return Err("web worker reservation");
    }
    install(tid, mapping, 0, 2)?;
    let mut t = thread(tid);
    t.task = 3;
    t.parent = 2;
    t.creator = if tid > 3 { 3 } else { 0 };
    t.info = info;
    t.state = SUSPENDED;
    LAST.store(tid, Ordering::Release);
    Ok(())
}
