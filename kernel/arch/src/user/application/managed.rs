//! Local binding between a signed native provider and an independently
//! scheduled static client. One receive ticket can be outstanding. Only the
//! original authority may settle it. No user pointers are saved across calls.
use super::*;
mod movement;
pub(super) mod persona;
pub(super) mod web;
pub(super) use movement::{release, safe_point};

const PID: u64 = 2;
const TID: u64 = 2;
const REQUEST: usize = 14;
const ANSWER: usize = 13;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Empty,
    Running,
    Target,
    Stopped,
    Installed,
    Retired,
    Exited,
}

struct State {
    phase: Phase,
    status: u64,
    ticket: [u64; REQUEST],
    revoked: bool,
    loan: u64,
    sealed: bool,
    mobile: bool,
    node: u64,
    fs_handles: u64,
    trace: bool,
    dispatched: bool,
    continued: bool,
    movement: movement::Move,
}
static APP: Mutex<State> = Mutex::new(State {
    phase: Phase::Empty,
    status: 0,
    ticket: [0; REQUEST],
    revoked: false,
    loan: 0,
    sealed: false,
    mobile: false,
    node: 0,
    fs_handles: 0,
    trace: false,
    dispatched: false,
    continued: false,
    movement: movement::Move::new(),
});

pub(super) fn owns(app: &Process, pid: u64) -> bool {
    pid == PID
        && app.go_runtime
        && app.providers
        && matches!(
            app.root.get(b"etc/glenda/application"),
            Ok(b"move-v1\n" | b"move-private-v1\n" | b"async-v1\n")
        )
}

fn filesystem(s: &State, number: u64) -> bool {
    number as u32 == 42 && number >> 32 < s.fs_handles
}

// Only the first dispatch of the installed continuation and its first
// subsequent call or exit bracket user execution. Release alone does not.
pub(super) fn dispatching(pc: u64) {
    if pc == movement::POINT {
        let mut s = APP.lock();
        if s.trace && s.node == 2 && s.phase == Phase::Running && !s.dispatched {
            log(format_args!(
                "GLENDA:APP dispatch pid={PID} tid={TID} pc={pc:#x}"
            ));
            s.dispatched = true;
        }
    }
}

fn continued(s: &mut State) {
    if s.dispatched && !s.continued {
        log(format_args!(
            "GLENDA:APP continued pid={PID} tid={TID} runGen=2"
        ));
        s.continued = true;
    }
}

pub(super) fn submit(reply: u64, p: &[u64; 32]) -> bool {
    let mut s = APP.lock();
    if s.phase != Phase::Running
        || s.ticket[0] != 0
        || p[1] != PID
        || p[2] != TID
        || reply == 0
        || !(8..=64).contains(&p[5])
        || !(43..=45).contains(&p[6]) && !filesystem(&s, p[6])
        || p[6] == 43 && s.revoked
    {
        return false;
    }
    continued(&mut s);
    s.ticket[..6].copy_from_slice(&[reply, p[1], p[2], p[4], p[5], p[31]]);
    s.ticket[6..].copy_from_slice(&p[6..14]);
    // Retain a single, exact output reservation across an unknown receipt.
    // Query and Ack cannot recreate it, even after the result is consumed.
    if !s.sealed && s.loan == 0 && p[4..14] == [1, 64, 45, p[31], 2, 7, 43, 0, 4096, 65536] {
        s.loan = reply;
        if s.trace {
            log(format_args!(
                "GLENDA:APP drain pid={PID} request=2 pending=1"
            ));
        }
    }
    true
}

pub(super) fn exited(status: u64) {
    let mut s = APP.lock();
    continued(&mut s);
    s.phase = Phase::Exited;
    s.status = status;
    s.loan = 0;
    s.ticket.fill(0);
}

fn begin(app: &Process) -> u64 {
    let (mobile, private) = match app.root.get(b"etc/glenda/application") {
        Ok(b"async-v1\n") => (false, false),
        Ok(b"move-v1\n") => (true, false),
        Ok(b"move-private-v1\n") => (true, true),
        _ => return errno(13),
    };
    let node = match app.root.get(b"etc/glenda/node") {
        Ok([1]) => 1,
        Ok([2]) if mobile => 2,
        _ => return errno(13),
    };
    if !owns(app, PID) || APP.lock().phase != Phase::Empty {
        return errno(16);
    }
    let Ok(fs_handles) = launch::fs_handles(app.root) else {
        return errno(13);
    };
    let target = node == 2;
    let prepared = process::attach_application(app, target);
    // Sealing the new image and retiring a failed staging root both
    // activate the kernel tables. Return to the controller's translations
    // even if no task switch is needed before the next Invoke.
    machine::publish_user(process::root());
    if let Err(e) = prepared {
        log(format_args!("GLENDA:APP prepare error={e}"));
        return errno(8);
    }
    let mut s = APP.lock();
    s.mobile = mobile;
    s.fs_handles = fs_handles;
    s.trace = mobile && app.root.get(b"etc/glenda/fs-handles").is_ok();
    s.movement.private = private;
    s.node = node;
    s.phase = if target {
        Phase::Target
    } else {
        Phase::Running
    };
    log(format_args!(
        "GLENDA:APP prepared pid={PID} tid={TID} mobile={mobile} stopped={target}"
    ));
    process::client(PID, 1)
}

fn poll(user: u64) -> u64 {
    let s = APP.lock();
    let mut words = s.ticket;
    let code = match s.phase {
        Phase::Empty => return errno(3),
        Phase::Running => u64::from(words[0] != 0),
        Phase::Exited => {
            words[0] = s.status;
            2
        }
        Phase::Stopped => 3,
        Phase::Target => 4,
        Phase::Installed => 5,
        Phase::Retired => 6,
    };
    if !copy_user(1, true, user, words.as_ptr() as u64, (REQUEST * 8) as u64) {
        return errno(14);
    }
    code
}

fn complete(app: &Process, user: u64) -> u64 {
    let mut w = [0u64; ANSWER];
    if !copy_user(1, false, user, w.as_mut_ptr() as u64, (ANSWER * 8) as u64) {
        return errno(14);
    }
    let [id, status, business, value, len, ..] = w;
    let mut s = APP.lock();
    if s.phase != Phase::Running || id == 0 || s.ticket[0] != id {
        return errno(116);
    }
    if len > 64
        || len != 0 && value != 0
        || business != 0 && len | value != 0
        || status != 0 && (business | value | len != 0 || status != (-20i64) as u64)
    {
        return errno(22);
    }
    let mut ep = threads::endpoint(TID);
    let Some(Endpoint { mapping, pair }) = ep.as_mut() else {
        return errno(3);
    };
    let before = pair.cursors().2;
    let mut scratch = Inbox([0; 1024]);
    reply_payload(&mut scratch, len as usize, &w[5..]);
    // UNKNOWN is an endpoint abort, never a made-up successful payload.
    let (method, args) = if status == 0 {
        (0x602, [id, business, value, len])
    } else {
        (0x604, [id, 2, 0, 0])
    };
    let req = Request {
        number: INVOKE,
        handle: RECEIVE_HANDLE,
        method,
        args,
    };
    if pair
        .invoke(
            app.boot,
            UserRole::Receiver,
            req,
            machine::ticks(),
            &mut scratch,
        )
        .0
        != 0
    {
        return errno(22);
    }
    mapping.publish(pair, before);
    threads::complete_application(id).unwrap_or_else(|e| fail(e));
    if s.trace && s.ticket[3..5] == [1, 64] && s.ticket[6] == 45 && s.ticket[8] == 2 {
        log(format_args!(
            "GLENDA:APP settled pid={PID} request=2 status={}",
            status as i64
        ));
    }
    s.ticket.fill(0);
    0
}

fn transfer(write: bool, id: u64, off: u64, ptr: u64, n: u64) -> u64 {
    let mut s = APP.lock();
    let permitted = if write {
        s.loan == id && off == 4096 && n <= 65536
    } else {
        s.ticket[0] == id
            && s.ticket[3..5] == [1, 44]
            && filesystem(&s, s.ticket[6])
            && off == 0
            && n == 6
    };
    if s.phase != Phase::Running
        || id == 0
        || n == 0
        || !permitted
        || !off.checked_add(n).is_some_and(|v| v <= HEAP_BYTES)
    {
        return errno(13);
    }
    // Both clients are stopped while the bound loan is accessed. A result
    // writer is independent of the original submission's local B2 receipt.
    let task = process::task(PID);
    let Some(child) = task.as_ref() else {
        return errno(3);
    };
    if !child
        .address
        .permits(HEAP + off, n, if write { 2 } else { 1 })
        || !copy_user(1, !write, ptr, child.address.alias(HEAP + off), n)
    {
        return errno(14);
    }
    if write {
        s.loan = 0;
        s.sealed = true;
        if s.trace {
            log(format_args!(
                "GLENDA:APP delivered pid={PID} request=2 bytes={n}"
            ));
        }
    }
    n
}

fn revoke(id: u64, port: u64, claim: u64) -> u64 {
    let mut s = APP.lock();
    // This single consumer is parked on Ack. All copies are synchronous,
    // so no writer remains when its logical authorization is withdrawn.
    if s.phase != Phase::Running
        || s.revoked
        || !s.sealed
        || s.loan != 0
        || id == 0
        || port != 43
        || claim == 0
        || s.ticket[0] != id
        || s.ticket[3..5] != [3, 16]
        || s.ticket[6..8] != [port, claim]
    {
        return errno(13);
    }
    s.revoked = true;
    0
}

pub(super) fn command(app: &Process, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    if !app.providers || threads::current() != 1 || threads::pid() != 1 {
        return errno(13);
    }
    match op {
        0x210 if a | b | c | d == 0 => begin(app),
        0x211 if b == (8 * REQUEST) as u64 && c | d == 0 => poll(a),
        0x212 if b == (8 * ANSWER) as u64 && c | d == 0 => complete(app, a),
        0x213 | 0x214 => transfer(op == 0x214, a, b, c, d),
        0x215 if d == 0 => revoke(a, b, c),
        0x216..=0x21f => movement::command(app, op, a, b, c, d),
        0x240..=0x25e => web::command(app, op, a, b, c, d),
        0x230..=0x232 => persona::command(app, op, a, b, c, d),
        _ => errno(22),
    }
}
