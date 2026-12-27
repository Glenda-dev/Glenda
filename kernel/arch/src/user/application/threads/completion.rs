//! A terminal result belongs to the logical thread, not its dying stack.
//! All entry points run in the serialized carrier, with no address lock held.
use super::super::{HEAP, HEAP_BYTES, copy_user};
use super::*;
#[derive(Copy, Clone, Default)]
struct Ticket {
    port: u64,
    epoch: u64,
    serial: u64,
    task: u64,
    offset: u64,
    owner: u64,
}
#[derive(Default)]
struct Slot {
    result: u64,
    ticket: Option<Ticket>,
}
static SLOTS: [Mutex<Slot>; LIMIT] = [const {
    Mutex::new(Slot {
        result: 0,
        ticket: None,
    })
}; LIMIT];
fn slot(id: u64) -> MutexGuard<'static, Slot> {
    SLOTS[(id - 1) as usize].lock()
}

pub(super) fn reset(id: u64) {
    *slot(id) = Slot::default();
}

pub(super) fn matches(id: u64, value: u64) -> bool {
    slot(id).result == value
}

// Before the authenticated Port owner is retired, release any claim that
// has not yet won publication. The target retains its own result and may
// still be joined. The service gate orders this against publish().
pub(super) fn abandon_owner(task: u64, owner: u64) {
    for lock in &SLOTS {
        let mut entry = lock.lock();
        if entry
            .ticket
            .is_some_and(|t| t.owner == owner && t.task == task)
        {
            entry.ticket = None;
        }
    }
}

pub(super) fn record_result(me: u64, value: u64) {
    slot(me).result = value;
}

pub(super) fn publish(me: u64) {
    let mut entry = slot(me);
    let Some(ticket) = entry.ticket.take() else {
        let mut t = thread(me);
        if t.info[1] >> 32 & 1 != 0 {
            t.state = REAPED;
            entry.result = 0;
            // Record terminal ownership before another preparation or status
            // query can observe the reusable slot. EXITED alone is too early.
            if PROCESS.get().is_some_and(|app| app.go_smp) {
                let [tid, _, _, _, binding, _, stack, size] = t.info;
                let rx = binding - 8 * PAGE;
                log(format_args!(
                    "GLENDA:THREAD reaped tid={tid} stack={stack:#x} size={size} rx={rx:#x}"
                ));
            }
        }
        return;
    };
    let data = [core::mem::take(&mut entry.result), 0, 0, 0];
    // The boot heap is fixed and cannot be unmapped. Fail closed if its
    // authorization has gone away, never advertise bytes not yet committed.
    if !copy_user(
        ticket.task,
        true,
        HEAP + ticket.offset + 64,
        data.as_ptr() as u64,
        32,
    ) || resident::call(21, 82, ticket.port, ticket.epoch, ticket.serial, me) != 0
    {
        fail("native join publication");
    }
    thread(me).state = REAPED;
}

fn join(app: &Process, a: u64) -> u64 {
    if a % 8 != 0 || !app.service.owns(a, 48) {
        return errno(14);
    }
    // SAFETY: Copied from a checked, stopped signed provider's private block.
    let [logical, port, epoch, serial, offset, task] = unsafe { (a as *const [u64; 6]).read() };
    let owner = current();
    let logical_owner = super::logical(owner);
    if task != pid() || offset > HEAP_BYTES - 96 || epoch == 0 || serial == 0 {
        return errno(22);
    }
    let Some(id) = resolve(logical) else {
        return errno(116);
    };
    if id == owner {
        return errno(35);
    }
    let exited = {
        let t = thread(id);
        if task != t.task || !matches!(t.state, STARTED | EXITING | EXITED) {
            return errno(116);
        }
        if t.info[1] >> 32 & 1 != 0 {
            return errno(22);
        }
        t.state == EXITED
    };
    for lock in &SLOTS {
        if let Some(old) = lock.lock().ticket
            && old.task == task
            && old.offset < offset + 96
            && offset < old.offset + 96
        {
            return errno(16);
        }
    }
    let mut command = [0u64; 8];
    if !copy_user(task, false, HEAP + offset, command.as_mut_ptr() as u64, 64) || command != [0; 8]
    {
        return errno(22);
    }
    let mut entry = slot(id);
    if entry.ticket.is_some() {
        return errno(16);
    }
    match resident::call(21, 81, port, epoch, serial, id) as i64 {
        0 => {}
        -9 => return errno(16),
        _ => return errno(13),
    }
    entry.ticket = Some(Ticket {
        port,
        epoch,
        serial,
        task,
        offset,
        owner: logical_owner,
    });
    drop(entry);
    if exited {
        publish(id);
    }
    0
}
pub(in super::super) fn managed(app: &Process, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    if op == 32 && b == 48 && c | d == 0 {
        return join(app, a);
    }
    if op == 32 && b == 0 {
        let rc = resident::call(21, 86, a, c, d, 0);
        if rc == 0 {
            for lock in &SLOTS {
                let mut e = lock.lock();
                if let Some(t) = e.ticket
                    && (t.owner, t.port, t.epoch, t.serial) == (logical(current()), a, c, d)
                {
                    e.ticket = None;
                    break;
                }
            }
        }
        return rc;
    }
    if b | c | d != 0 {
        return errno(22);
    }
    let Some(a) = resolve(a) else {
        return errno(116);
    };
    let task = pid();
    let mut t = thread(a);
    if t.task != task || !matches!(t.state, STARTED | EXITING | EXITED) {
        return errno(116);
    }
    match op {
        33 => {
            if slot(a).ticket.is_some() {
                return errno(16);
            }
            if t.info[1] >> 32 & 1 != 0 {
                return errno(22);
            }
            t.info[1] |= 1 << 32;
            if t.state == EXITED {
                slot(a).result = 0;
                t.state = REAPED;
            }
        }
        34 if t.state == STARTED => {
            t.info[1] |= 4 << 32;
            resident::interrupt(a);
        }
        _ => return errno(116),
    }
    0
}
