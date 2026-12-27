//! Explicitly signed, source-only fixture. The controller can hold one
//! local page at the stopped boundary. It cannot choose a VA, select a
//! foreign root or grant the companion process an execution permit.
use super::*;

const COMPANION: u64 = 3;

pub(super) struct Hold {
    va: u64,
    shared: bool,
}

fn map(task: &mut process::Task, shared: bool, va: u64) -> Result<()> {
    let mem = &mut task.address;
    if !mem.permits(va, PAGE, 3) {
        return Err("admission page");
    }
    // SAFETY: This is a fresh writable mapping in the stopped task.
    unsafe { (mem.alias(va) as *mut u64).write(0x6170_706c_6963_6174) };
    if !shared {
        // A program can retain a nonzero page and remove write permission.
        // Recreating just the executable and writable pages loses its data.
        if mem.edit(va, PAGE, Some(1)) != 0 || !mem.permits(va, PAGE, 1) || mem.permits(va, PAGE, 2)
        {
            return Err("admission read-only page");
        }
        log(format_args!(
            "GLENDA:APP hold anonymous pid={PID} writable=0 bytes={PAGE}"
        ));
        return Ok(());
    }
    let mut other = process::task(COMPANION);
    if other.is_some() {
        return Err("admission companion busy");
    }
    let mut image = task.image;
    image.client = process::client(COMPANION, image.epoch);
    let address = mem.fork(BINDING, COMPANION, image.client)?;
    if address.root == mem.root
        || address.alias(va) != mem.alias(va)
        || !address.permits(va, PAGE, 3)
    {
        return Err("admission fork alias");
    }
    *other = Some(process::Task {
        address,
        image,
        objects: objects::Objects::new(),
    });
    log(format_args!(
        "GLENDA:APP hold shared pid={PID} companion={COMPANION} writable=1 bytes={PAGE}"
    ));
    Ok(())
}

pub(super) fn change(hold: &mut Option<Hold>, action: u64) -> Result<u64> {
    let mut task = process::task(PID);
    let task = task.as_mut().ok_or("admission source missing")?;
    match action {
        1 | 2 if hold.is_none() => {
            let shared = action == 1;
            let va = task.address.mmap(PAGE, 3, action);
            if va % PAGE != 0 || va < MAP_BASE {
                return Err("admission mmap");
            }
            if let Err(e) = map(task, shared, va) {
                if task.address.edit(va, PAGE, None) != 0 {
                    return Err("admission rollback");
                }
                return Err(e);
            }
            *hold = Some(Hold { va, shared });
        }
        0 => {
            let h = hold.as_ref().ok_or("admission hold missing")?;
            if h.shared {
                let mut other = process::task(COMPANION);
                let mem = &other.as_ref().ok_or("admission companion missing")?.address;
                if mem.alias(h.va) != task.address.alias(h.va) || !mem.permits(h.va, PAGE, 3) {
                    return Err("admission companion changed");
                }
                drop(other.take());
            }
            if task.address.edit(h.va, PAGE, None) != 0 || task.address.permits(h.va, PAGE, 1) {
                return Err("admission unmap");
            }
            log(format_args!(
                "GLENDA:APP hold released pid={PID} shared={}",
                h.shared
            ));
            *hold = None;
        }
        _ => return Err("admission hold operation"),
    }
    Ok(0)
}
