//! Signed clients-v2 exercises a real caller exit after publication. The
//! second call has its own private root and proxy. Only opaque receipt and
//! cleanup responsibility outlive revocation, never the disconnected grant.
use super::*;
use channels::Event;

static SECOND: Mutex<Option<Active>> = Mutex::new(None);
static CLEANUP: Mutex<State> = Mutex::new(State::Empty);
enum State {
    Empty,
    Waiting {
        grant: Expected,
        owner: u64,
    },
    Closing {
        reply: Expected,
        owner: u64,
        token: u64,
    },
    Reclaimed(u64),
    Verified,
}

#[inline(never)]
fn issue(
    m: &mut Manager,
    boot: &BootInfo<'_>,
    elf: &[u8],
    pa: u64,
    tables: &mut Tables,
) -> Result<()> {
    if SECOND.lock().is_some() || !matches!(*CLEANUP.lock(), State::Empty) {
        return Err("duplicate file session");
    }
    let mut second = Active::start(m, 5, boot, elf, pa + 3 * BIG, tables, false)?;
    {
        let first = ACTIVE.lock();
        let first = first.as_ref().ok_or("first file session")?;
        if !first.app.waiting()
            || first.session.pending.is_none()
            || first.session.serial != 1
            || first.app.principal() == second.app.principal()
            || first.session.epoch == second.session.epoch
            || first.mapping.root == second.mapping.root
            || first.mapping.pa + 3 * BIG != second.mapping.pa
        {
            return Err("file session isolation");
        }
    }
    second.session.serial = 1;
    second.drive(m, &[]).map_err(|_| "second file client")?;
    if !second.app.waiting() || second.session.pending.is_none() || second.session.serial != 2 {
        return Err("second file publication");
    }
    *SECOND.lock() = Some(second);
    Ok(())
}

#[inline(never)]
fn disconnect(m: &mut Manager, tables: &mut Tables) -> Result<()> {
    let mut second = SECOND.lock().take().ok_or("unowned file publication")?;
    let owner = second.app.principal();
    let s = &mut second.session;
    let mut p = s.pending.take().ok_or("missing posted request")?;
    if p.index != 0 || p.op != 1 || s.calls != 1 || s.completed != 0 {
        return Err("wrong posted request");
    }
    let proof = p.expected.take().ok_or("missing late receipt")?;
    let g = s.grants[0].take().ok_or("missing file authority")?;
    // Fence admission before releasing either SEND. There is no success CQ,
    // and the guest's later receipt cannot reach the exited thread's heap.
    s.command(m, 18, g.tag, 0, 0, 0)
        .map_err(|_| "file revoke")?;
    if s.command(m, 15, g.tag, 5, 1, 0) != Err(7) {
        return Err("old file branch accepted");
    }
    *CLEANUP.lock() = State::Waiting {
        grant: proof,
        owner,
    };
    s.proxy
        .abandon(&mut p.flight)
        .map_err(|_| "abandon inner send")?;
    s.proxy.revoke(g.client).map_err(|_| "file pending grant")?;
    second.app.disconnect().map_err(|_| "disconnect caller")?;
    s.file
        .take()
        .ok_or("missing file endpoint")?
        .close()
        .map_err(|_| "close file endpoint")?;
    second.mapping.close(second.app, tables, false)?;
    log(format_args!(
        "GLENDA:EXPORT_CUT el=0 principal={owner} pending=2 posted=2 revoked=1 send_drained=2 roots_retired=1"
    ));
    Ok(())
}

fn receipt(m: &mut Manager, b: &[u8]) -> Result<bool> {
    if b.len() < 64 {
        return Err("truncated file receipt");
    }
    let serial = u64at(b, 16);
    let mut cleanup = CLEANUP.lock();
    match (&*cleanup, serial) {
        (State::Waiting { grant, owner }, 2) => {
            let (a, token, _, _) = grant.parse(5, 1, b).map_err(|_| "late file grant")?;
            if a.business != 0 || token <= 1 {
                return Err("no late session");
            }
            let mut buf = [0; 4224];
            let (reply, n) = Expected::build(5, token, 3, 6, 2, &[], &[], &mut buf)
                .map_err(|_| "close late file")?;
            channels::send(5, &buf[..n]).map_err(|_| "queue late file close")?;
            *cleanup = State::Closing {
                reply,
                owner: *owner,
                token,
            };
            Ok(true)
        }
        (
            State::Closing {
                reply,
                owner,
                token,
            },
            3,
        ) => {
            let (a, _, _, _) = reply
                .parse(6, 2, b)
                .map_err(|_| "late file cleanup receipt")?;
            if a.business != 0 {
                return Err("unconfirmed late cleanup");
            }
            log(format_args!(
                "GLENDA:EXPORT_DRAIN principal={owner} disposition=closed published=0 retry=0 serial=3"
            ));
            *cleanup = State::Reclaimed(*token);
            Ok(true)
        }
        (State::Reclaimed(token), 1) => {
            if b.len() < 80 || u64at(b, 56) == *token {
                return Err("retired token reused");
            }
            let mut first = ACTIVE.lock();
            let first = first.as_mut().ok_or("missing original client")?;
            if !first.app.waiting() || first.session.serial != 1 || m.seq != 3 {
                return Err("original owner lost");
            }
            first.session.serial = 3;
            *cleanup = State::Verified;
            Ok(false)
        }
        (State::Verified, 4 | 5) => Ok(false),
        _ => Err("unexpected file transfer"),
    }
}
pub(super) fn handle(
    m: &mut Manager,
    boot: &BootInfo<'_>,
    elf: &[u8],
    pa: u64,
    tables: &mut Tables,
    event: &Event,
    b: &[u8],
) -> Result<bool> {
    match event {
        Event::Demand => {
            if ACTIVE.lock().is_none() {
                return Ok(false);
            }
            issue(m, boot, elf, pa, tables)?;
            Ok(true)
        }
        Event::Posted => {
            disconnect(m, tables)?;
            Ok(true)
        }
        Event::Reply(n) => receipt(m, &b[..*n]),
    }
}
pub(super) fn finished() -> Result<()> {
    if !matches!(*CLEANUP.lock(), State::Verified) || SECOND.lock().is_some() {
        return Err("file responsibility outstanding");
    }
    Ok(())
}
