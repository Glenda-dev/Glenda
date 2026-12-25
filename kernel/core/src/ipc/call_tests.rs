use super::*;
use crate::cspace::REVOKED;

const ORIGIN: Caller = Caller {
    thread_oid: 51,
    exec_gen: 6,
    address_oid: 0x4f,
};
const ARGS: [u64; 4] = [7, 11, 22, 33];
const BIND: u64 = 1 << 15;

fn manager() -> Space<4> {
    let mut admin = Space::new(42);
    admin.install(1, 7, 6, 16 | BIND, false).unwrap();
    admin.install(2, 9, 4, BIND, false).unwrap();
    admin.install(3, 7, 6, 16, false).unwrap();
    admin
}

fn receiver() -> Space<4> {
    let mut space = Space::new(42);
    space.install(1, 7, 6, RECV | 16 | 8, false).unwrap();
    space
}

fn bind(f: impl FnOnce(&mut Channel<16, 16>, &mut Space<4>)) {
    tests::fixture(|q, r| {
        let mut space = receiver();
        assert_eq!(q.accept_call(r, 50, 0), Err(DENIED));
        assert_eq!(
            q.bind_receiver(&manager(), 1, 2, 9, &mut space),
            Ok(Reply(0, 1, 0))
        );
        f(q, &mut space)
    });
}

fn subject(space: &Space<4>) -> Receiver<'_, 4> {
    Receiver {
        space,
        h: 1,
        principal: 6,
        instance: 1,
    }
}

fn slot<'a>(r: Receiver<'a, 4>, token: AcceptCall, out: &'a mut Control) -> CallTarget<'a, 4> {
    CallTarget {
        token,
        receiver: r,
        cpu: 2,
        until: 50,
        output: out,
    }
}

fn send(q: &mut Channel<16, 16>, r: Receiver<4>) -> u64 {
    let t = q.accept_call(r, 50, 0).unwrap();
    let result = q
        .call(1, ARGS, ORIGIN, 1, &mut [slot(r, t, &mut [0; 1024])])
        .unwrap();
    assert_eq!(result.token, t);
    assert_eq!(result.registers.0, 0);
    assert_eq!(result.registers.2, 7);
    assert_ne!(result.registers.1, 0);
    result.registers.1
}

#[test]
fn bind_checks_objects_rights_and_old_waiters() {
    tests::fixture(|q, _| {
        let admin = manager();
        let mut b = receiver();
        assert_eq!(q.bind_receiver(&admin, 3, 2, 9, &mut b), Err(DENIED));
        assert_eq!(q.bind_receiver(&admin, 1, 2, 99, &mut b), Err(DENIED));
        assert_eq!(
            q.bind_receiver(&admin, 1, 2, 9, &mut Space::<4>::new(43)),
            Err(DENIED)
        );
        assert_eq!(q.bind_receiver(&admin, 1, 2, 9, &mut b), Ok(Reply(0, 1, 0)));
        let mut other = receiver();
        assert_eq!(q.accept_call(subject(&other), 50, 0), Err(DENIED));
        let r = subject(&b);
        let token = q.accept_call(r, 50, 0).unwrap();
        assert_eq!(q.accept(r, 0, 50, 0), Err(BUSY));
        assert_eq!(q.bind_receiver(&admin, 1, 2, 9, &mut other), Err(BUSY));
        assert_eq!(q.poll_accept_call(token, 2, true), Ok(Some(CANCELLED)));
        assert_eq!(q.poll_accept_call(token, 2, true), Err(STALE));
        let id = send(q, r);
        assert_eq!(q.bind_receiver(&admin, 1, 2, 9, &mut other), Err(BUSY));
        q.reply(r, id, 0, 66, 0, None).unwrap();
        assert_eq!(
            q.bind_receiver(&admin, 1, 2, 9, &mut other),
            Ok(Reply(0, 2, 0))
        );
        assert_eq!(q.accept_call(r, 50, 0), Err(DENIED));
        assert_eq!(q.accept_call(subject(&other), 50, 0), Err(STALE));
        assert_eq!(q.resume_call(ORIGIN), Ok(Reply(0, 0, 66)));
        let new = Receiver {
            instance: 2,
            ..subject(&other)
        };
        assert!(send(q, new) > id);
        assert_eq!(q.reply(new, id, 0, 1, 0, None), Err(STALE));
    })
}

#[test]
fn fifo_eligibility_and_untrusted_addresses() {
    bind(|q, b| {
        let r = subject(b);
        let other = Receiver { principal: 88, ..r };
        let first = q.accept_call(r, 100, 0).unwrap();
        let second = q.accept_call(other, 100, 0).unwrap();
        let mut a = [0xcc; 1024];
        let mut b = [0xdd; 1024];
        let mut choices = [slot(other, second, &mut b), slot(r, first, &mut a)];
        choices[0].cpu = 7;
        choices[0].until = 0;
        assert_eq!(q.call(1, ARGS, ORIGIN, 50, &mut choices), Err(AGAIN));
        assert_eq!(
            q.call(1, [1 << 32, 0, 0, 0], ORIGIN, 1, &mut choices),
            Err(RANGE)
        );
        assert_eq!(q.call(3, ARGS, ORIGIN, 1, &mut choices), Err(DENIED));
        choices[0].until = 51;
        let args = [7, 0xffff_ffff_8000_0000, u64::MAX, 1];
        let caller = Caller {
            address_oid: 0,
            ..ORIGIN
        };
        let d = q.call(1, args, caller, 1, &mut choices).unwrap();
        let id = d.registers.1;
        assert_eq!((d.token, d.cpu), (first, 2));
        assert_eq!(choices[0].output, &[0xdd; 1024]);
        let control = &choices[1].output;
        assert_eq!(&control[..8], b"GIC1\x01\0\0\0");
        assert_eq!(word(*control, 8), 0x0001_0080_0000_0615);
        assert!(zero(&control[16..32]) && zero(&control[128..]));
        let want = [id, 0, 5, 42, 51, 6, 0, 1, 7, args[1], args[2], args[3]];
        for (i, value) in want.into_iter().enumerate() {
            assert_eq!(word(*control, 32 + 8 * i), value)
        }
        assert_eq!(q.poll_accept_call(first, 2, false), Err(STALE));
        assert_eq!(q.reply(other, id, 0, 1, 0, None), Err(DENIED));
        assert_eq!(q.reply(r, id, 0, 1, 1, None), Err(INVALID));
        q.reply(r, id, 1, 2, 0, None).unwrap();
        assert_eq!(q.resume_call(ORIGIN), Err(STALE));
        assert_eq!(q.resume_call(caller), Ok(Reply(0, 1, 2)));
        let d = q.call(1, ARGS, ORIGIN, 50, &mut choices).unwrap();
        assert_eq!((d.token, d.cpu), (second, 7));
        q.retire_receiver(other).unwrap();
        assert_eq!(q.resume_call(ORIGIN), Ok(Reply::error(UNKNOWN)));
    })
}

#[test]
fn late_reply_uses_only_the_original_thread_and_call_namespace() {
    bind(|q, b| {
        let r = subject(b);
        let id = send(q, r);
        assert_eq!(q.resume_short(), Err(STALE));
        assert_eq!(q.cancel_call(ORIGIN, 1, id), Err(STALE));
        assert_eq!(q.resume_call(ORIGIN), Ok(Reply(-16, id, 2)));
        assert_eq!(q.resume_call(ORIGIN), Err(STALE));
        assert_eq!(q.collect_short(1, id), Err(STALE));
        assert_eq!(q.cancel_short(1, id), Err(STALE));
        for wrong in [
            Caller {
                thread_oid: 52,
                ..ORIGIN
            },
            Caller {
                exec_gen: 7,
                ..ORIGIN
            },
            Caller {
                address_oid: 0,
                ..ORIGIN
            },
        ] {
            assert_eq!(q.cancel_call(wrong, 1, id), Err(STALE));
            assert_eq!(q.collect_call(wrong, 1, id, 0, 1), Err(STALE));
        }
        assert_eq!(q.collect_call(ORIGIN, 2, id, 0, 1), Err(STALE));
        assert_eq!(q.collect_call(ORIGIN, 1, id, 0, 1), Err(AGAIN));
        assert_eq!(q.collect_call(ORIGIN, 1, id, 2, 1), Ok(None));
        assert_eq!(q.collect_call(ORIGIN, 1, id, 2, 2), Err(TIMEOUT));
        q.cancel_call(ORIGIN, 1, id).unwrap();
        assert_eq!(q.check(r, id, 1), Ok(Reply(0, 1, u64::MAX)));
        let short = q.accept(r, 0, 100, 0).unwrap();
        assert_eq!(q.short(1, [7, 11, 22, id], 0, 1, r, short), Err(BUSY));
        q.abort(r, id, 1).unwrap();
        assert_eq!(q.cancel_call(ORIGIN, 1, id), Err(STALE));
        assert_eq!(q.reply(r, id, 0, 66, 0, None), Err(STALE));
        assert_eq!(q.call::<4>(1, ARGS, ORIGIN, 1, &mut []), Err(BUSY));
        assert_eq!(q.short(1, [7, 11, 22, id], 0, 1, r, short), Err(BUSY));
        assert_eq!(
            q.collect_call(ORIGIN, 1, id, 1, 5),
            Ok(Some(Reply::error(CANCELLED)))
        );
        assert_eq!(q.collect_call(ORIGIN, 1, id, 0, 5), Err(STALE));
        let grant = q.short(1, [7, 11, 22, id], 0, 1, r, short).unwrap()[2];
        assert_eq!(q.resume_short(), Ok(Reply(-16, id, 1)));
        assert_eq!(q.call::<4>(1, ARGS, ORIGIN, 1, &mut []), Err(BUSY));
        assert_eq!(q.cancel_call(ORIGIN, 1, id), Err(STALE));
        assert_eq!(q.collect_call(ORIGIN, 1, id, 0, 5), Err(STALE));
        q.reply(r, grant, 1, 33, 0, None).unwrap();
        assert_eq!(q.collect_short(1, id), Ok(Reply(0, 1, 33)));
    })
}

#[test]
fn ordered_backlog_and_full_cq_have_different_effects() {
    bind(|q, b| {
        let r = subject(b);
        assert_eq!(q.call::<4>(1, ARGS, ORIGIN, 1, &mut []), Err(AGAIN));
        let token = q.accept_call(r, 10, 0).unwrap();
        let mut output = [0xa5; 1024];
        assert_eq!(
            q.submit(1, 0, 16, 1, |i| tests::sq(i as u64 + 1)),
            Reply(0, 16, 16)
        );
        assert_eq!(
            q.call(1, ARGS, ORIGIN, 1, &mut [slot(r, token, &mut output)]),
            Err(AGAIN)
        );
        assert_eq!(output, [0xa5; 1024]);
        for cookie in 1..=16 {
            q.cancel(1, cookie).unwrap();
        }
        assert_eq!(q.poll_accept_call(token, 2, false), Ok(Some(AGAIN)));
        assert_eq!(q.submit(1, 16, 1, 2, |_| tests::sq(17)).0, AGAIN);
        let before = q.cursors();
        let cqe = *q.completion(0).unwrap();
        let id = send(q, r);
        q.reply(r, id, 0, 66, 0, None).unwrap();
        assert_eq!(q.resume_call(ORIGIN), Ok(Reply(0, 0, 66)));
        assert_eq!(q.completion(0), Some(&cqe));
        assert_eq!(q.cursors(), before);
    })
}

#[test]
fn failed_reservation_does_not_publish_or_consume_a_waiter() {
    bind(|q, b| {
        let r = subject(b);
        let token = q.accept_call(r, 10, 0).unwrap();
        let mut output = [0xaa; 1024];
        let mut targets = [slot(r, token, &mut output)];
        *q.replies = u64::MAX;
        assert_eq!(q.call(1, ARGS, ORIGIN, 0, &mut targets), Err(EXHAUSTED));
        *q.replies = 2;
        q.completion.seq = u64::MAX;
        assert_eq!(q.call(1, ARGS, ORIGIN, 0, &mut targets), Err(EXHAUSTED));
        q.completion.seq = 1;
        q.event_seq = u64::MAX;
        assert_eq!(q.call(1, ARGS, ORIGIN, 0, &mut targets), Err(EXHAUSTED));
        q.event_seq = 1;
        assert_eq!(q.call(1, ARGS, ORIGIN, 10, &mut targets), Err(AGAIN));
        assert_eq!(*q.replies, 2);
        assert_eq!(output, [0xaa; 1024]);
        assert_eq!(q.poll_accept_call(token, 10, false), Ok(Some(TIMEOUT)));
        let t = q.accept_call(r, 20, 11).unwrap();
        let revoke = b.revoke(6, 1).unwrap();
        assert_eq!(
            q.call(1, ARGS, ORIGIN, 12, &mut [slot(subject(b), t, &mut output)]),
            Err(AGAIN)
        );
        assert_eq!(q.poll_accept_call(t, 12, true), Ok(Some(CANCELLED)));
        b.progress(6, revoke).unwrap();
    })
}

#[test]
fn teardown_drains_leases_without_waking_a_new_epoch() {
    bind(|q, b| {
        let r = subject(b);
        let id = send(q, r);
        let ticket = q.sender.revoke(5, 1).unwrap();
        assert_eq!(q.sender.progress(5, ticket), Err(AGAIN));
        assert_eq!(q.call::<4>(1, ARGS, ORIGIN, 1, &mut []), Err(REVOKED));
        assert_eq!(q.resume_call(ORIGIN), Ok(Reply(-16, id, 2)));
        let before = q.completion.seq;
        q.abandon_call(ORIGIN).unwrap();
        assert_eq!(q.collect_call(ORIGIN, 1, id, 0, 1), Err(STALE));
        assert_eq!(q.check(r, id, 3), Ok(Reply(0, 1, u64::MAX)));
        let w = q.accept_call(r, 50, 0).unwrap();
        q.begin_shutdown(r).unwrap();
        assert!(!q.drained());
        assert_eq!(q.poll_accept_call(w, 2, false), Ok(Some(CLOSED)));
        assert!(!q.drained());
        q.retire_receiver(r).unwrap();
        assert!(q.drained());
        assert_eq!(q.reply(r, id, 0, 66, 0, None), Err(STALE));
        assert_eq!(q.completion.seq, before);
        q.sender.progress(5, ticket).unwrap();
        q.sender.finish(5, ticket).unwrap();
    })
}
