//! Lifetime of the actual descriptor, avail and used rings and one
//! in-flight chain. The synchronous provider never yields or enters EL1
//! between begin and release. A VM reset must drain even unread queues.
use super::*;
mod ledger;
use ledger::Pins;
static PINS: Mutex<Pins> = Mutex::new(Pins::new());
type Check<T> = core::result::Result<T, i64>;
pub(super) fn access(leaf: Leaf, gpa: u64, data: &[u8], write: bool) -> Check<()> {
    PINS.lock().check(leaf, gpa, data, write)
}
pub(in super::super) fn loan(data: &[u8]) -> Check<()> {
    if data.len() != 64 {
        return Err(RANGE);
    }
    let guard = ACTIVE.lock();
    let scope = guard.as_ref().ok_or(DENIED)?;
    if scope.cfg.arg1 != 0 {
        return Err(DENIED);
    }
    // SAFETY: the enclosing monitor is stopped with ACTIVE borrowed.
    let vm = unsafe { &mut (*(scope.owner as *mut Domain)).vm };
    // SAFETY: ACTIVE binds this hardware root and owner for one stopped call.
    unsafe {
        PINS.lock().command(
            vm,
            scope.cfg,
            core::array::from_fn(|i| {
                u64::from_le_bytes(data[i * 8..i * 8 + 8].try_into().unwrap())
            }),
        )
    }
}

pub(super) fn drain(root: u64) -> Result<()> {
    let [queues, posted, completed, resets] = PINS.lock().drain(root)?;
    log(format_args!(
        "GLENDA:VM1 pins root={root} queues={queues} posted={posted} completed={completed} resets={resets} live=0"
    ));
    Ok(())
}
