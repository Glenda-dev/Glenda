//! Per-thread local dispatch for the signed Unix provider. The controller
//! receives a unique opaque ticket, not a remote address-space handle.
//! Local files stay on the ordinary Unix Files path. Forwarding to it is
//! deferred until the outer provider invocation has fully returned.
use super::*;
mod motion;
use core::sync::atomic::{AtomicBool, AtomicU64};
pub(in super::super) use motion::{detached, safe_point};

#[derive(Clone, Copy)]
struct Call {
    ticket: u64,
    reply: u64,
    slot: u64,
    p: [u64; 32],
    consumed: bool,
    local: bool,
}
static ACTIVE: AtomicBool = AtomicBool::new(false);
static TERMINATED: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU64 = AtomicU64::new(1);
static SLOTS: [Mutex<Option<Call>>; 64] = [const { Mutex::new(None) }; 64];

fn slot(tid: u64) -> MutexGuard<'static, Option<Call>> {
    SLOTS[(tid - 1) as usize].lock()
}

// Local-only arrays must stay on the resident path, where a blocking
// request can park. A forwarded file call cannot own a scheduler wait.
fn remote_vector(p: &[u64; 32]) -> bool {
    if p[4] == 2 {
        if p[5] != 52 || p[8] == 0 || p[8] > 128 {
            return false;
        }
        let mut rows = [0u64; 128];
        return copy_user(p[1], false, p[7], rows.as_mut_ptr() as u64, p[8] * 8)
            && rows[..p[8] as usize]
                .iter()
                .any(|v| (128..192).contains(&(*v as u32)));
    }
    let n = p[7] as u32;
    if p[5] != 56 || !(129..=1024).contains(&n) {
        return false;
    }
    let bits = u64::MAX >> (192 - n.min(192));
    for i in 7..10 {
        let set = (p[i] >> 32) | (p[i + 1] << 32);
        let mut word = 0u64;
        if set != 0
            && let Some(high) = set.checked_add(16)
            && copy_user(p[1], false, high, core::ptr::addr_of_mut!(word) as u64, 8)
            && word & bits != 0
        {
            return true;
        }
    }
    false
}

fn selected(p: &[u64; 32]) -> bool {
    let fd = p[7] as u32;
    let remote = (128..192).contains(&fd);
    match (p[6], p[4]) {
        // Both sides of a move must keep the same Unix time domain,
        // including calls made by the master before fork.
        (4, 1) => true,
        // Only deployed web processes have the second descriptor range.
        (3, 17) => true,
        (9, 1) => fd == 2,
        (9, 2) => {
            p[1] == motion::WORKER
                && p[5] == 28
                && fd == 1
                && (p[7] >> 32) & !0x80000 == 0x802
                && motion::forward_ports()
        }
        (9, 3..=13) => remote,
        (5, 3 | 23) => true,
        (5, 1 | 2 | 4 | 6 | 8 | 9 | 11 | 12 | 14 | 15) => remote,
        (8, 1) => p[1] == 3 && p[5] == 20 && p[8] & 0x800 != 0,
        (8, 2 | 3) => p[1] == 3 && remote_vector(p),
        (8, 4..=6 | 10) => true,
        (6, 1 | 3) if p[1] == 3 => motion::forward_maps(),
        (8, 7) if p[1] == 3 => motion::forward_words(),
        (46..=48 | 0x20001..=0x20040, _) | (49, 1) if p[1] == motion::WORKER => {
            motion::forward_ports()
        }
        _ => false,
    }
}

pub(in super::super) fn submit(reply: u64, p: &[u64; 32]) -> bool {
    if !ACTIVE.load(Ordering::Relaxed)
        || !matches!(p[1], 2 | 3)
        || !(8..=64).contains(&p[5])
        || !selected(p)
    {
        return false;
    }
    let tid = threads::current();
    let mut entry = slot(tid);
    if entry.is_some() || reply == 0 {
        fail("overlapping web request");
    }
    let ticket = NEXT.fetch_add(1, Ordering::Relaxed);
    if ticket == 0 {
        fail("web ticket exhaustion");
    }
    *entry = Some(Call {
        ticket,
        reply,
        slot: tid,
        p: *p,
        consumed: false,
        local: false,
    });
    true
}

pub(in super::super) fn exited(pid: u64) {
    if ACTIVE.load(Ordering::Relaxed) && pid >= 2 {
        for entry in &SLOTS {
            let mut entry = entry.lock();
            if entry.is_some_and(|x| x.p[1] == pid) {
                *entry = None;
            }
        }
        if pid == 2 {
            TERMINATED.store(true, Ordering::Release);
        }
    }
}

fn launch(app: &Process) -> u64 {
    if app.root.get(b"etc/glenda/application") != Ok(b"nginx-v1\n")
        || ACTIVE.load(Ordering::Relaxed)
    {
        return errno(13);
    }
    let target = match app.root.get(b"etc/glenda/node") {
        Ok([1]) => false,
        Ok([2]) => true,
        _ => return errno(13),
    };
    let result = motion::configure(app, target).and_then(|_| process::attach_web(app, target));
    machine::publish_user(process::root());
    if let Err(e) = result {
        log(format_args!("GLENDA:WEB launch rejected {e}"));
        return errno(8);
    }
    ACTIVE.store(true, Ordering::Release);
    log(format_args!(
        "GLENDA:WEB prepared pid=2 interpreter=true stopped={target}"
    ));
    process::client(2, 1)
}

fn poll(ptr: u64) -> u64 {
    if TERMINATED.load(Ordering::Acquire) {
        return 2;
    }
    for entry in &SLOTS[1..] {
        let mut pending = entry.lock();
        let Some(q) = pending.as_mut().filter(|q| !q.consumed) else {
            continue;
        };
        let p = &q.p;
        let mut b = [0u64; REQUEST];
        b[..6].copy_from_slice(&[q.ticket, p[1], p[2], p[4], p[5], p[31]]);
        b[6..].copy_from_slice(&p[6..14]);
        if !copy_user(1, true, ptr, b.as_ptr() as u64, (8 * REQUEST) as u64) {
            return errno(14);
        }
        q.consumed = true;
        return 1;
    }
    motion::event()
}
fn lookup(ticket: u64) -> Option<Call> {
    SLOTS[1..]
        .iter()
        .find_map(|s| (*s.lock()).filter(|q| q.consumed && !q.local && q.ticket == ticket))
}

fn answer(app: &Process, q: Call, business: u64, value: u64, len: u64, words: &[u64]) -> u64 {
    if business > 4095
        || business != 0 && value | len != 0
        || len > 64
        || len != 0 && value != 0
        || len > words.len() as u64 * 8
    {
        return errno(22);
    }
    let mut entry = slot(q.slot);
    if entry.is_none_or(|r| r.ticket != q.ticket) {
        return errno(116);
    }
    let mut guard = threads::endpoint(q.slot);
    let Some(Endpoint { mapping, pair }) = guard.as_mut() else {
        return errno(3);
    };
    let before = pair.cursors().2;
    let req = Request {
        number: INVOKE,
        handle: RECEIVE_HANDLE,
        method: 0x602,
        args: [q.reply, business, value, len],
    };
    let mut scratch = Inbox([0; 1024]);
    reply_payload(&mut scratch, len as usize, words);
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
    threads::complete_pending(q.slot, q.p[1], q.reply).unwrap_or_else(|e| fail(e));
    if (business != 0 && business != 11 && business != 2)
        || q.p[6] == 5 && matches!(q.p[4], 9 | 11 | 12)
        || q.p[6] == 8 && q.p[4] == 6
    {
        log(format_args!(
            "GLENDA:WEB settled ticket={} pid={} tid={} handle={} op={} fd={} errno={business} value={value}",
            q.ticket, q.p[1], q.p[2], q.p[6], q.p[4], q.p[7] as u32
        ));
    }
    *entry = None;
    0
}

/// Some(false) means blocked on a controller reply. Some(true) means a
/// nonblocking operation was forwarded locally and completed on this turn.
pub(in super::super) fn wake(app: &Process, tid: u64, reply: u64) -> Option<bool> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let Some(mut q) = *slot(tid) else { return None };
    if q.reply != reply {
        fail("web reply mismatch");
    }
    if !q.local {
        return Some(false);
    }
    threads::as_caller(tid, || app.service.call(&mut q.p)).unwrap_or_else(|e| fail(e));
    if q.p[16] != 0 || resident::blocked(tid) || answer(app, q, q.p[14], q.p[15], 0, &[]) != 0 {
        fail("web forward");
    }
    Some(true)
}

fn settle(app: &Process, ptr: u64) -> u64 {
    let mut w = [0u64; ANSWER];
    if !copy_user(1, false, ptr, w.as_mut_ptr() as u64, (ANSWER * 8) as u64) {
        return errno(14);
    }
    let [id, status, business, value, len, ..] = w;
    if status != 0
        || len > 64
        || w[5..]
            .iter()
            .enumerate()
            .any(|(i, &v)| i * 8 >= len as usize && v != 0)
    {
        return errno(22);
    }
    let Some(q) = lookup(id) else {
        return errno(116);
    };
    answer(app, q, business, value, len, &w[5..])
}

pub(super) fn command(app: &Process, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    if op == 0x240 && a | b | c | d == 0 {
        return launch(app);
    }
    if !ACTIVE.load(Ordering::Acquire) {
        return errno(13);
    }
    match op {
        0x241 if b == (8 * REQUEST) as u64 && c | d == 0 => poll(a),
        0x242 if b == (8 * ANSWER) as u64 && c | d == 0 => settle(app, a),
        0x243 | 0x244 if (1..=1 << 20).contains(&d) => {
            let Some(q) = lookup(a) else {
                return errno(116);
            };
            let write = op == 0x244;
            let task = process::task(q.p[1]);
            let Some(child) = task.as_ref() else {
                return errno(3);
            };
            if !child.address.permits(b, d, if write { 2 } else { 1 })
                || !copy_user(1, !write, c, child.address.alias(b), d)
            {
                return errno(14);
            }
            d
        }
        0x245 if b | c | d == 0 => {
            let Some(q) = lookup(a) else {
                return errno(116);
            };
            if !matches!((q.p[6], q.p[4]), (5, 3 | 23)) {
                return errno(13);
            }
            slot(q.slot).as_mut().unwrap().local = true;
            0
        }
        0x246 if b < 128 && c <= u32::MAX as u64 && d <= 1 => {
            let Some(q) = lookup(a) else {
                return errno(116);
            };
            if d == 1 {
                if q.p[1] != 3
                    || !motion::forward_ports()
                    || !(q.p[6] == 47 && matches!(q.p[4], 1 | 2)
                        || (q.p[6], q.p[4]) == (0x20000 + q.p[2], 7))
                {
                    return errno(13);
                }
                return threads::as_caller(q.slot, || Ok(resident::poll_bound(b, c)))
                    .unwrap_or_else(|e| fail(e));
            }
            let interest = q.p[1] == 3
                && motion::forward_ports()
                && ((q.p[6], q.p[4]) == (47, 3) || (q.p[6], q.p[4]) == (0x20000 + q.p[2], 7));
            if !matches!((q.p[6], q.p[4]), (8, 2 | 3 | 6)) && !interest {
                return errno(13);
            }
            threads::as_caller(q.slot, || Ok(resident::call(9, 21, b, c, 0, 0)))
                .unwrap_or_else(|e| fail(e))
        }
        0x247..=0x249 | 0x250..=0x25e => motion::command(app, op, a, b, c, d),
        _ => errno(22),
    }
}
