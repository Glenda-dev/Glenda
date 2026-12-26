//! Private software model. No physical mappings, CPU or production proofs.
use super::*;
const V: u64 = 0xffff_ffff_8000_0000;
fn set(data: &mut [u8], start: usize, value: u64) {
    data[start..start + 8].copy_from_slice(&value.to_le_bytes());
}
struct TestImage;
impl Image for TestImage {
    fn executable(&self, pc: u64) -> bool {
        (V..V + 0x100000).contains(&pc)
    }
}
fn fixture() -> Layout<'static> {
    Layout {
        image_va: V,
        order: 4,
        page_shift: 12,
        page: 4096,
        machine: 62,
        window_bytes: 4096,
        features: 0,
        nonce: 1,
        cpu_count: 1,
        clock_hz: 3_000_000_000,
        va_bits: 48,
        pa_bits: 48,
        image: &TestImage,
    }
}

// This isolated backend can only own the fixture's in-memory objects.
struct Model<'a> {
    boot: &'a Layout<'a>,
    local: Space<4>,
    entry: Option<Entry>,
    stack_owner: Option<Instance>,
    fenced: Option<Instance>,
    invalidating: bool,
    started: bool,
    window: Result<u64>,
}

impl Host for Model<'_> {
    fn ram(&self, v: View) -> Result<u64> {
        if (8..=10).contains(&v.oid) {
            Ok(16384)
        } else {
            Err(DENIED)
        }
    }
    fn identity(&self, _: &Binding) -> Result<Identity> {
        Ok(Identity {
            principal: 7,
            partition: 1,
            thread_h: 1,
            space_h: 2,
            notify_h: 3,
            invoke_va: V + 0x300,
        })
    }
    fn bind(&mut self, b: &Binding, id: Identity) -> Result<()> {
        if self.entry.is_some() {
            return Err(BUSY);
        }
        let mut local = Space::new(1);
        for (h, oid, ty, rights) in b.grants(id) {
            local.install(h, oid, ty, rights, true)?
        }
        let mut rx = [0; 384];
        let e = b.initialize_header(self.boot, id, &mut rx)?;
        if rx[256..264] != *b"GST1\x01\0\0\0"
            || word(&rx, 35) != 0
            || word(&rx, 37) != 0
            || word(&rx, 39) != 7
            || word(&rx, 41) != 0
            || word(&rx, 47) != V + 0x300
        {
            return Err(INVALID);
        }
        self.local = local;
        self.entry = Some(e);
        Ok(())
    }
    fn window(&self, _: u64, _: Identity) -> Result<(u64, u64, [u64; 12])> {
        Ok((
            4,
            self.window?,
            [V + 0x4000000, 4096, 1, 0, 0, 0, 0, 4096, 32, 0, 0, 0],
        ))
    }
    fn ready(&mut self, _: Instance) -> Result<()> {
        if self.entry.is_none() || self.stack_owner.is_some() {
            return Err(BUSY);
        }
        Ok(())
    }
    fn permit(&mut self, i: Instance) -> Result<core::num::NonZeroU64> {
        self.ready(i)?;
        core::num::NonZeroU64::new(1000).ok_or(INVALID)
    }
    fn activate(&mut self, i: Instance, initial: bool) -> Result<()> {
        if self.started == initial || self.stack_owner.is_some() {
            return Err(INVALID);
        }
        self.stack_owner = Some(Instance {
            seq: i.seq + 1,
            ..i
        });
        self.started = true;
        Ok(())
    }
    fn fence(&mut self, i: Instance, _: Option<u64>) {
        self.fenced = Some(i)
    }
    fn quiesce(&mut self, i: Instance) -> Result<()> {
        if self.fenced != Some(i) {
            return Err(STALE);
        }
        if self.stack_owner.is_some() {
            return Err(AGAIN);
        }
        self.fenced = None;
        Ok(())
    }
    fn drain(&mut self, _: Instance) -> Result<()> {
        if self.stack_owner.is_some() || self.fenced.is_some() {
            return Err(DENIED);
        }
        if self.invalidating {
            return Err(AGAIN);
        }
        self.entry = None;
        Ok(())
    }
}
const TX: u64 = V + 0x2000000;
const RX_VA: u64 = TX + 0x10000;
const STACK: u64 = TX + 0x20000;

fn vector() -> Control {
    let mut c = [0; 1024];
    c[..16].copy_from_slice(b"GIC1\x01\0\0\0\x0a\x04\0\0\xa0\0\x01\0");
    for (i, v) in [7, 4, TX, RX_VA, 0, 0, 0x200, 0, 0, 0, 8, STACK, 0]
        .iter()
        .enumerate()
    {
        set(&mut c, 32 + i * 8, *v)
    }
    c
}

fn install(s: &mut Space<8>) -> Result<()> {
    for (h, oid, ty, mask) in [
        (5, 2, 4, CTL | BIND | Q | CREATE),
        (6, 6, 5, Q | RUN | CTL | BIND | 2),
        (7, 7, 4, Q | CREATE | BIND),
        (4, 4, 7, Q | WAIT | SIGNAL | BIND),
        (8, 8, 2, RW),
        (9, 9, 2, RX),
        (10, 10, 2, RW),
    ] {
        s.install(h, oid, ty, mask, true)?;
    }
    Ok(())
}
fn model<'a>(boot: &'a Layout<'a>) -> Model<'a> {
    Model {
        boot,
        local: Space::new(1),
        entry: None,
        stack_owner: None,
        fenced: None,
        invalidating: true,
        started: false,
        window: Err(AGAIN),
    }
}

fn verify(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(INVALID) }
}

/// Exercise the frozen registration vector on private software state only.
/// No production CSpace, page table, stack or scheduler is touched.
#[inline(never)]
pub fn exercise() -> Result<()> {
    let boot = fixture();
    lifecycle(&boot)
}

#[inline(never)]
fn lifecycle(boot: &Layout<'_>) -> Result<()> {
    let mut m = model(boot);
    let mut s = Space::new(1);
    install(&mut s)?;
    let c = Caller {
        space: &s,
        space_oid: 2,
        principal: 1,
        first_root: true,
    };
    let mut t = Carrier::new(s.lookup(6)?)?;
    let mut control = vector();
    let p = [6, 1, 0, 0];
    let other = Caller {
        principal: 7,
        first_root: false,
        ..c
    };
    verify(t.register_checked(&other, 5, p, &control, boot, &mut m) == Err(DENIED))?;
    verify(t.register_checked(&c, 5, p, &control, boot, &mut m)? == (2, 1))?;
    verify(t.register_checked(&c, 5, p, &control, boot, &mut m) == Err(STALE))?;
    verify(t.query(&c, 6, 0, &mut control)? == (1, 2) && word(&control, 9) == 1 && !m.started)?;
    let e = m.entry.ok_or(INVALID)?;
    verify(
        e.pc == V + 0x200 && e.sp == STACK + 16384 && e.args == [1, 2, TX, RX_VA] && e.tls == 0,
    )?;
    verify(t.ready(&other, 6, 2, &mut m) == Err(DENIED))?;
    t.ready(&c, 6, 2, &mut m)?;
    verify(t.activate(t.instance(), &mut m) == Err(STALE))?;
    let permit = t.permit(t.instance(), &mut m)?;
    let run = t.activate(permit, &mut m)?;
    let stop = t.stop(&c, 6, run.seq, &mut m)?;
    verify(t.progress(stop, &mut m) == Err(AGAIN))?;
    verify(m.stack_owner.take() == Some(run))?;
    let (seq, id) = t.progress(stop, &mut m)?;
    verify(id == 2 && t.progress(stop, &mut m) == Err(STALE))?;
    t.ready(&other, 6, seq, &mut m)?;
    let resumed = t.permit(t.instance(), &mut m)?;
    verify(t.activate(permit, &mut m) == Err(STALE))?;
    let active = t.activate(resumed, &mut m)?;
    let exit = t.exit(&c, 6, 0, &mut m)?;
    verify(
        t.instance().generation == 2
            && t.progress(exit, &mut m) == Err(AGAIN)
            && m.fenced.is_some(),
    )?;
    verify(m.stack_owner.take() == Some(active))?;
    verify(t.progress(exit, &mut m) == Err(AGAIN) && m.entry.is_some())?;
    m.invalidating = false;
    t.progress(exit, &mut m)?;
    verify(t.progress(exit, &mut m) == Err(STALE) && m.entry.is_none() && t.state == State::Exited)
}

#[test]
fn frozen_lifecycle() {
    exercise().unwrap()
}

#[test]
fn malformed_registration_never_commits() {
    let boot = fixture();
    let mut m = model(&boot);
    let mut s = Space::new(1);
    install(&mut s).unwrap();
    let derived = s.derive(6, CTL | BIND, 0).unwrap();
    let c = Caller {
        space: &s,
        space_oid: 2,
        principal: 1,
        first_root: true,
    };
    let mut t = Carrier::new(s.lookup(6).unwrap()).unwrap();
    let p = [6, 1, 0, 0];
    assert_eq!(
        t.register_checked(&c, 5, [derived, 1, 0, 0], &vector(), &boot, &mut m),
        Err(DENIED)
    );
    for (offset, value, error) in [
        (0, 0, BAD_ABI),
        (8, 0x40a, BAD_ABI),
        (24, 1, INVALID),
        (136, 1, INVALID),
        (48, RX_VA, BUSY),
        (56, STACK, BUSY),
        (80, u64::MAX, RANGE),
        (80, 0x100000, RANGE),
        (104, TX, RANGE),
        (112, 9, DENIED),
        (120, 1, RANGE),
        (128, 1, RANGE),
    ] {
        let mut input = vector();
        set(&mut input, offset, value);
        assert_eq!(
            t.register_checked(&c, 5, p, &input, &boot, &mut m),
            Err(error)
        );
        assert!(m.entry.is_none() && t.state == State::New);
    }
    let mut input = vector();
    for (pos, x) in [
        (64, 9),
        (72, STACK + 0x4000),
        (88, 10),
        (96, STACK + 0x8000),
        (104, STACK + 0x8010),
    ] {
        set(&mut input, pos, x)
    }
    t.register_checked(&c, 5, p, &input, &boot, &mut m).unwrap();
    assert_eq!(m.entry.unwrap().pc, STACK + 0x4200);
    let old = t.revoke(&mut m).unwrap();
    m.fenced = None;
    assert_eq!(t.progress(old, &mut m), Err(QUARANTINED));
    m.fenced = Some(old);
    assert_eq!(t.progress(old, &mut m), Err(QUARANTINED));
    assert!(m.entry.is_some());
}

#[test]
fn window_query_is_local_and_read_only() {
    let boot = fixture();
    let mut m = model(&boot);
    let mut s = Space::new(1);
    install(&mut s).unwrap();
    let c = Caller {
        space: &s,
        space_oid: 2,
        principal: 1,
        first_root: true,
    };
    let mut t = Carrier::new(s.lookup(6).unwrap()).unwrap();
    t.register_checked(&c, 5, [6, 1, 0, 0], &vector(), &boot, &mut m)
        .unwrap();
    t.ready(&c, 6, 2, &mut m).unwrap();
    let i = t.permit(t.instance(), &mut m).unwrap();
    t.activate(i, &mut m).unwrap();
    let mut out = [255; 1024];
    let local = Caller {
        space: &m.local,
        space_oid: 7,
        principal: 7,
        first_root: false,
    };
    assert_eq!(t.window_info(&local, 2, &m, &mut out), Err(AGAIN));
    m.local.install(4, 19, 3, Q | 256, true).unwrap();
    let local = Caller {
        space: &m.local,
        space_oid: 7,
        principal: 7,
        first_root: false,
    };
    m.window = Err(crate::cspace::REVOKED);
    assert_eq!(
        t.window_info(&local, 2, &m, &mut out),
        Err(crate::cspace::REVOKED)
    );
    m.window = Ok(8);
    assert_eq!(t.window_info(&c, 2, &m, &mut out), Err(DENIED));
    assert_eq!(t.window_info(&local, 2, &m, &mut out), Ok((4, 8)));
    assert_eq!(&out[..16], b"GIC1\x01\0\0\0\x0c\x04\0\0\x80\0\x01\0");
    assert_eq!(word(&out, 4), V + 0x4000000);
    assert!(out[128..].iter().all(|&b| b == 0));
    assert_eq!(t.allow_user_context(), Err(DENIED));
    let space = core::mem::replace(&mut m.local, Space::new(1));
    let local = Caller {
        space: &space,
        space_oid: 7,
        principal: 7,
        first_root: false,
    };
    assert_eq!(
        t.register_checked(&local, 2, [1, 1, 0, 0], &vector(), &boot, &mut m),
        Err(DENIED)
    );
    let old = t.exit(&local, 1, 0, &mut m).unwrap();
    assert_eq!(t.progress(old, &mut m), Err(AGAIN));
    assert_eq!(m.stack_owner.take(), Some(old));
    m.invalidating = false;
    assert_eq!(t.progress(old, &mut m), Ok((0, 0)));
    assert_eq!(t.allow_user_context(), Err(DENIED));
}

#[test]
fn ticket_wait_binds_space_owner_generation_and_publication() {
    retry_publication(false);
    retry_publication(true);
}

#[cfg(test)]
fn retry_publication(consumed: bool) {
    use crate::invoke::{INVOKE, Reply, Request, TIMEOUT};
    let boot = fixture();
    let mut m = model(&boot);
    let mut s = Space::new(1);
    install(&mut s).unwrap();
    let caller = Caller {
        space: &s,
        space_oid: SPACE,
        principal: 1,
        first_root: true,
    };
    let mut t = Carrier::new(s.lookup(6).unwrap()).unwrap();
    t.register_checked(&caller, ADMIN, [6, 1, 0, 0], &vector(), &boot, &mut m)
        .unwrap();
    t.ready(&caller, 6, 2, &mut m).unwrap();
    let permit = t.permit(t.instance(), &mut m).unwrap();
    t.activate(permit, &mut m).unwrap();
    let mut local = core::mem::replace(&mut m.local, Space::new(1));
    let mut watch = watch::Watch::create(&mut local, 7, 4, 177).unwrap();
    assert!(matches!(
        watch::Watch::create(&mut local, 7, 4, 178),
        Err(BUSY)
    ));
    let pin = local.admit(1, SIGNAL).unwrap();
    let ticket = local.restrict(7, 1, Q | WAIT).unwrap();
    let req = Request {
        number: INVOKE,
        handle: 1,
        method: 0x501,
        args: [ticket, 10, 0, 0],
    };
    let arm = |target, mask| Request {
        method: 0x503,
        args: [ticket, target, mask, 0],
        ..req
    };
    assert_eq!(watch.invoke(&t, &mut local, arm(4, 1)), Ok(Reply(0, 0, 0)));
    assert_eq!(watch.invoke(&t, &mut local, arm(4, 4)), Ok(Reply(0, 0, 0)));
    for (target, mask, code) in [(3, 1, DENIED), (4, 0, INVALID), (2, 1, WRONG_TYPE)] {
        assert_eq!(watch.invoke(&t, &mut local, arm(target, mask)), Err(code));
    }
    let mut other = Space::<4>::new(1);
    other.install(4, 177, 7, WAIT | SIGNAL, false).unwrap();
    assert_eq!(watch.invoke(&t, &mut other, arm(4, 1)), Err(STALE));
    assert_eq!(watch.publish(&mut local), Ok(None));
    let wait::Progress::Blocked(mut wait) = t.wait_progress(&mut local, req, 1, &mut m).unwrap()
    else {
        panic!()
    };
    let epoch = t.instance();
    assert_eq!(t.ready(&caller, 6, epoch.seq, &mut m), Err(BUSY));
    assert_eq!(wait.quiesce(&mut t, &mut m), Err(AGAIN));
    m.stack_owner = None;
    wait.quiesce(&mut t, &mut m).unwrap();
    assert_eq!(
        wait.wake(&mut t, &mut Space::<4>::new(1), epoch, 10, &mut m),
        Err(STALE)
    );
    assert_eq!(
        wait.wake(
            &mut t,
            &mut local,
            Instance {
                generation: 2,
                ..epoch
            },
            10,
            &mut m
        ),
        Err(STALE)
    );
    assert_eq!(wait.wake(&mut t, &mut local, epoch, 9, &mut m), Err(AGAIN));
    m.stack_owner = Some(epoch);
    assert_eq!(wait.wake(&mut t, &mut local, epoch, 10, &mut m), Err(BUSY));
    assert_eq!(watch.peek(&local), Ok(Reply(0, 0, 1)));
    local.complete(pin).unwrap();
    assert_eq!(watch.publish(&mut local), Ok(Some(2)));
    assert_eq!(watch.publish(&mut local), Ok(None));
    assert_eq!(watch.peek(&local), Ok(Reply(0, 4, 2)));
    m.stack_owner = None;
    if consumed {
        local.progress(7, ticket).unwrap();
        local.finish(7, ticket).unwrap();
        assert_eq!(wait.wake(&mut t, &mut local, epoch, 11, &mut m), Err(STALE));
        assert_eq!(t.instance(), epoch);
        return;
    }
    assert_eq!(
        wait.wake(&mut t, &mut local, epoch, 11, &mut m),
        Ok(Reply::error(TIMEOUT))
    );
    assert_eq!(wait.wake(&mut t, &mut local, epoch, 11, &mut m), Err(STALE));
    let permit = t.permit(t.instance(), &mut m).unwrap();
    t.activate(permit, &mut m).unwrap();
    assert_eq!(
        wait.deliver(&t, &mut local, ticket),
        Ok(Reply::error(TIMEOUT))
    );
    assert_eq!(watch.invoke(&t, &mut local, arm(4, 4)), Ok(Reply(0, 0, 0)));
    let consume = Request {
        handle: 4,
        method: 0x703,
        args: [2, 4, 0, 0],
        ..req
    };
    assert_eq!(watch.invoke(&t, &mut local, consume), Ok(Reply(0, 4, 3)));
    assert_eq!(watch.peek(&local), Ok(Reply(0, 0, 3)));
    local.finish(7, ticket).unwrap();
    assert_eq!(watch.invoke(&t, &mut local, arm(4, 1)), Err(STALE));
    assert_eq!(watch.peek(&local), Ok(Reply(0, 0, 3)));
}

#[test]
fn notice_wait_transitions() {
    for outcome in [
        Notice::Published,
        Notice::PublishedThenRevoked,
        Notice::Unmatched,
        Notice::Timeout,
        Notice::Restricted,
        Notice::Revoked,
    ] {
        notice_wait(outcome);
    }
}

#[cfg(test)]
#[derive(Clone, Copy)]
enum Notice {
    Published,
    PublishedThenRevoked,
    Unmatched,
    Timeout,
    Restricted,
    Revoked,
}

#[cfg(test)]
fn notice_wait(outcome: Notice) {
    use crate::invoke::{INVOKE, Reply, Request, TIMEOUT};
    let boot = fixture();
    let mut m = model(&boot);
    let mut s = Space::new(1);
    install(&mut s).unwrap();
    let caller = Caller {
        space: &s,
        space_oid: SPACE,
        principal: 1,
        first_root: true,
    };
    let mut t = Carrier::new(s.lookup(6).unwrap()).unwrap();
    t.register_checked(&caller, ADMIN, [6, 1, 0, 0], &vector(), &boot, &mut m)
        .unwrap();
    t.ready(&caller, 6, 2, &mut m).unwrap();
    let permit = t.permit(t.instance(), &mut m).unwrap();
    t.activate(permit, &mut m).unwrap();
    let mut local = core::mem::replace(&mut m.local, Space::new(1));
    let mut watch = if matches!(outcome, Notice::Revoked | Notice::PublishedThenRevoked) {
        watch::Watch::revocable(&mut local, 7, 4, 177).unwrap()
    } else {
        watch::Watch::create(&mut local, 7, 4, 177).unwrap()
    };
    use crate::cspace::{NO_RESOURCE, REVOKED};
    use watch::Progress::{Blocked, Immediate};
    let req = |seq, mask, end| Request {
        number: INVOKE,
        method: 0x703,
        handle: 4,
        args: [seq, mask, end, 0],
    };
    let running = t.instance();
    for (bad, code) in [
        (
            Request {
                number: 0,
                ..req(1, 4, 10)
            },
            INVALID,
        ),
        (
            Request {
                method: 0x503,
                ..req(1, 4, 10)
            },
            INVALID,
        ),
        (
            Request {
                handle: 3,
                ..req(1, 4, 10)
            },
            DENIED,
        ),
        (
            Request {
                args: [1, 4, 10, 1],
                ..req(1, 4, 10)
            },
            INVALID,
        ),
        (req(1, 4, u64::MAX), crate::invoke::UNSUPPORTED),
    ] {
        assert!(matches!(watch.wait(&mut t,&mut local,bad,1,&mut m),Err(e) if e==code));
        assert_eq!(t.instance(), running);
    }
    assert!(matches!(
        watch.wait(&mut t, &mut local, req(1, 0, 10), 1, &mut m),
        Err(INVALID)
    ));
    assert!(matches!(
        watch.wait(&mut t, &mut local, req(1, 4, 0), 1, &mut m),
        Err(AGAIN)
    ));
    assert!(
        matches!(watch.wait(&mut t,&mut local,req(1,4,10),10,&mut m),Ok(Immediate(r)) if r==Reply::error(TIMEOUT))
    );
    assert!(matches!(
        watch.wait(&mut t, &mut local, req(0, 4, 10), 10, &mut m),
        Ok(Immediate(Reply(0, 0, 1)))
    ));
    let pin = local.admit(1, SIGNAL).unwrap();
    let ticket = local.restrict(7, 1, Q | WAIT).unwrap();
    let arm = Request {
        number: INVOKE,
        method: 0x503,
        handle: 1,
        args: [ticket, 4, 6, 0],
    };
    watch.invoke(&t, &mut local, arm).unwrap();
    let a = local.admit(4, WAIT).unwrap();
    let b = local.admit(4, WAIT).unwrap();
    assert!(matches!(
        watch.wait(&mut t, &mut local, req(1, 4, 10), 1, &mut m),
        Err(NO_RESOURCE)
    ));
    local.complete(a).unwrap();
    local.complete(b).unwrap();
    assert_eq!(t.instance(), running);
    let mask = if matches!(outcome, Notice::Unmatched) {
        8
    } else {
        4
    };
    let Blocked(mut sleep) = watch
        .wait(&mut t, &mut local, req(1, mask, 10), 1, &mut m)
        .unwrap()
    else {
        panic!()
    };
    let epoch = t.instance();
    assert_eq!(sleep.deadline(), 10);
    assert_eq!(
        sleep.wake(&mut t, &mut local, &mut watch, epoch, 10, &mut m),
        Err(AGAIN)
    );
    let signalled = matches!(outcome, Notice::Published | Notice::PublishedThenRevoked);
    if signalled {
        // Signal between fence and stack handoff.
        local.complete(pin).unwrap();
        assert_eq!(watch.publish(&mut local), Ok(Some(2)));
        if matches!(outcome, Notice::PublishedThenRevoked) {
            // The notification consumed bit 4 before revocation, but
            // the carrier is still on its old stack. Keep the winner.
            let revoke = local.revoke(7, 4).unwrap();
            assert_eq!(local.progress(7, revoke), Err(AGAIN));
            assert_eq!(watch.publish(&mut local), Ok(None));
            watch.cancel(&mut local).unwrap();
            local.finish(7, revoke).unwrap();
            assert!(watch.peek(&local).is_err());
        }
    }
    m.stack_owner = None;
    sleep.quiesce(&mut t, &mut m).unwrap();
    assert_eq!(
        sleep.wake(&mut t, &mut local, &mut watch, running, 10, &mut m),
        Err(STALE)
    );
    assert_eq!(
        sleep.wake(
            &mut t,
            &mut Space::<4>::new(1),
            &mut watch,
            epoch,
            10,
            &mut m
        ),
        Err(STALE)
    );
    if !signalled {
        assert_eq!(
            sleep.wake(&mut t, &mut local, &mut watch, epoch, 9, &mut m),
            Err(AGAIN)
        );
    }
    let expected = match outcome {
        Notice::Published | Notice::PublishedThenRevoked => Reply(0, 4, 2),
        Notice::Unmatched => {
            local.complete(pin).unwrap();
            assert_eq!(watch.publish(&mut local), Ok(Some(2)));
            Reply(0, 0, 2)
        }
        Notice::Timeout => Reply::error(TIMEOUT),
        Notice::Restricted | Notice::Revoked => {
            let revoke = if matches!(outcome, Notice::Revoked) {
                local.revoke(7, 4).unwrap()
            } else {
                local.restrict(7, 4, SIGNAL).unwrap()
            };
            assert_eq!(local.progress(7, revoke), Err(AGAIN));
            assert_eq!(watch.publish(&mut local), Ok(None));
            watch.cancel(&mut local).unwrap();
            local.finish(7, revoke).unwrap();
            if matches!(outcome, Notice::Revoked) {
                local.install(8, 178, 7, WAIT | SIGNAL, false).unwrap();
                assert_eq!(watch.publish(&mut local), Ok(None));
                assert!(watch.peek(&local).is_err());
            }
            local.complete(pin).unwrap();
            Reply::error(REVOKED)
        }
    };
    m.stack_owner = Some(epoch);
    assert_eq!(
        sleep.wake(&mut t, &mut local, &mut watch, epoch, 10, &mut m),
        Err(BUSY)
    );
    if matches!(outcome, Notice::Timeout) {
        local.complete(pin).unwrap();
        assert_eq!(watch.publish(&mut local), Ok(Some(2)));
    }
    m.stack_owner = None;
    assert_eq!(
        sleep.wake(&mut t, &mut local, &mut watch, epoch, 11, &mut m),
        Ok(expected)
    );
    assert_eq!(
        sleep.wake(&mut t, &mut local, &mut watch, epoch, 11, &mut m),
        Err(STALE)
    );
    let permit = t.permit(t.instance(), &mut m).unwrap();
    t.activate(permit, &mut m).unwrap();
    assert_eq!(sleep.deliver(&t, &local, &watch), Ok(expected));
    if !matches!(
        outcome,
        Notice::Revoked | Notice::Restricted | Notice::PublishedThenRevoked
    ) {
        let bits = if matches!(outcome, Notice::Published) {
            2
        } else {
            6
        };
        assert_eq!(watch.peek(&local), Ok(Reply(0, bits, 2)));
        assert!(
            matches!(watch.wait(&mut t,&mut local,req(2,6,11),11,&mut m),Ok(Immediate(Reply(0,n,2))) if n==bits)
        );
    }
    local.finish(7, ticket).unwrap();
    assert!(!watch.pending());
}

#[test]
fn readonly_registration_and_retirement() {
    let mut layout = fixture();
    let mut s = Space::<256>::new(1);
    s.install(ADMIN, SPACE, 4, Q | CTL | BIND, true).unwrap();
    let mut rx = [0; 4096];
    let mut c = HostedConfig {
        code: [V + 0x200000, 4096],
        ro: [V + 0x201000, 4096],
        data: [V + 0x202000, 4096],
        stack: [V + 0x300000, 16384],
        tx: V + 0x400000,
        rx: V + 0x401000,
        tls: V + 0x202040,
        entry: V + 0x200020,
        invoke_va: V + 0x400,
    };
    assert!(matches!(
        Hosted::create(&mut s, &layout, 100, &c, &mut rx),
        Err(crate::invoke::UNSUPPORTED)
    ));
    layout.features = 1 << 10;
    c.ro[0] = c.data[0];
    assert!(matches!(
        Hosted::create(&mut s, &layout, 100, &c, &mut rx),
        Err(BUSY)
    ));
    c.ro[0] = V + 0x201000;
    let mut h = Hosted::create(&mut s, &layout, 100, &c, &mut rx).unwrap();
    let local = word(&rx, 34);
    assert_eq!(h.space_mut().lookup(local).unwrap().ty, 4);
    assert_eq!(word(&rx, 37), 0);
    h.space_mut().install(0x41, 100, 6, 1, true).unwrap();
    for _ in 0..3 {
        assert_eq!(h.enter(&s).unwrap().pc, c.entry);
        assert!(h.enter(&s).is_err());
        assert_eq!(h.retire(&mut s), Err(BUSY));
        h.leave(&s).unwrap();
    }
    h.retire(&mut s).unwrap();
    assert!(h.enter(&s).is_err());
    assert!(h.space_mut().lookup(0x41).is_err());
}
