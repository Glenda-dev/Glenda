extern crate std;

use super::*;
use crate::{cspace::REVOKED, invoke::BAD_HANDLE};
use std::{sync::Mutex, thread};

pub(super) fn sq(cookie: u64) -> Record {
    let mut s = [0; 128];
    s[0] = 1;
    put(&mut s, 8, cookie);
    s[40] = cookie as u8;
    s
}

pub(super) fn fixture(f: impl FnOnce(&mut Channel<16, 16>, Receiver<4>)) {
    let mut a = Space::new(42);
    a.install(1, 7, 6, SEND | 8, false).unwrap();
    a.install(2, 8, 7, WAIT, false).unwrap();
    a.install(3, 7, 6, RECV, false).unwrap();
    let mut b = Space::new(42);
    b.install(1, 7, 6, RECV | 16, false).unwrap();
    b.install(2, 7, 6, SEND, false).unwrap();
    let mut ids = 0;
    let mut q = Channel::new(&mut a, 5, 7, 1, &mut ids, 16, 8).unwrap();
    f(
        &mut q,
        Receiver {
            space: &b,
            h: 1,
            principal: 6,
            instance: 2,
        },
    );
}

#[test]
fn boot_vector() {
    assert_eq!(exercise(), Ok(()))
}

#[test]
fn capacity_prefix_out_of_order_and_wrap() {
    fixture(|q, r| {
        assert_eq!(
            q.submit(1, 0, 16, 0, |i| sq(16 - i as u64)),
            Reply(0, 16, 16)
        );
        assert_eq!(q.submit(1, 16, 1, 0, |_| sq(17)), Reply(AGAIN, 0, 16));
        assert_eq!(q.ack(1, 1), Err(RANGE));
        let mut out = [0xff; 1024];
        let mut ids = [0; 16];
        for (offset, n, more) in [(0, 7, 1), (7, 7, 1), (14, 2, 0)] {
            assert_eq!(q.take(r, 7, 0, &mut out), Ok(Reply(0, n as u64, more)));
            assert_eq!(half(&out, 12) as usize, 32 + 128 * n);
            assert!(zero(&out[32 + 128 * n..]));
            for j in 0..n {
                assert_eq!(out[64 + j * 128], (16 - offset - j) as u8);
                ids[offset + j] = word(&out, 32 + 128 * j);
            }
        }
        for (i, id) in ids.into_iter().rev().enumerate() {
            q.reply(r, id, id, 0, 0, None).unwrap();
            let e = q.completion(i as u64).unwrap();
            assert_eq!(word(e, 0), i as u64 + 1);
            assert_eq!(word(e, 32), i as u64 + 1);
            assert_eq!(q.submit(1, 16, 1, 0, |_| sq(17)), Reply(AGAIN, 0, 16));
        }
        assert_eq!(q.ack(1, 4), Ok(Reply(0, 4, 16)));
        assert_eq!(q.ack(1, 4), Ok(Reply(0, 4, 16)));
        assert_eq!(q.ack(1, 3), Err(RANGE));
        assert_eq!(q.submit(1, 16, 1, 0, |_| sq(5)), Reply(BUSY, 0, 16));
        assert_eq!(
            q.submit(1, 16, 5, 0, |i| sq(i as u64
                + 1
                + if i == 4 { 16 } else { 0 })),
            Reply(AGAIN, 4, 20)
        );
        for cookie in [2, 1, 4, 3] {
            q.cancel(1, cookie).unwrap()
        }
        assert_eq!(q.ack(1, 20), Ok(Reply(0, 20, 20)));
        assert_eq!(q.cursors(), (20, 20, 20, 21));
        assert!(q.completion(19).is_none());
    })
}

#[test]
fn malformed_snapshots_stop_without_reading_suffix() {
    fixture(|q, r| {
        for (offset, error) in [
            (0, BAD_HANDLE),
            (24, INVALID),
            (32, INVALID),
            (47, INVALID),
            (63, INVALID),
            (64, INVALID),
            (127, INVALID),
        ] {
            let mut s = sq(11);
            s[offset] = 0xff;
            assert_eq!(q.submit(1, 0, 1, 0, |_| s), Reply(error, 0, 0));
        }
        for (h, e) in [(2, WRONG_TYPE), (3, DENIED)] {
            let mut s = sq(0);
            s[0] = h;
            assert_eq!(q.submit(1, 0, 1, 0, |_| s), Reply(e, 0, 0));
        }
        let mut s = sq(1);
        s[44] = 65;
        assert_eq!(q.submit(1, 0, 1, 0, |_| s), Reply(RANGE, 0, 0));
        s = sq(1);
        s[36] = 1;
        s[24] = 1;
        assert_eq!(q.submit(1, 0, 1, 0, |_| s), Reply(UNSUPPORTED, 0, 0));
        assert_eq!(q.submit(2, 0, 1, 0, |_| panic!()), Reply::error(STALE));
        assert_eq!(
            q.submit(1, 0, 4, 0, |i| {
                assert!(i < 2);
                sq(1)
            }),
            Reply(BUSY, 1, 1)
        );
        let mut b = [0xab; 1024];
        assert_eq!(q.take(Receiver { h: 2, ..r }, 7, 0, &mut b), Err(DENIED));
        assert_eq!(q.take(r, 8, 0, &mut b), Err(RANGE));
        assert_eq!(b, [0xab; 1024]);
        q.take(r, 1, 0, &mut b).unwrap();
        let id = word(&b, 32);
        assert_eq!(q.abort(Receiver { principal: 99, ..r }, id, 1), Err(DENIED));
        assert_eq!(q.abort(Receiver { instance: 99, ..r }, id, 1), Err(STALE));
        assert_eq!(q.reply(r, id, 0, 0, 1, Some(&b)), Err(BAD_ABI));
        b.fill(0);
        b[..8].copy_from_slice(b"GIC1\x01\0\0\0");
        b[8] = 2;
        b[9] = 6;
        b[12] = 33;
        b[14] = 1;
        b[32] = 0xab;
        b[1023] = 1;
        assert_eq!(q.reply(r, id, 0, 0, 1, Some(&b)), Err(INVALID));
        b[1023] = 0;
        q.reply(r, id, u64::MAX, 2, 1, Some(&b)).unwrap();
        assert_eq!(q.completion(0).unwrap()[64], 0xab);
        assert_eq!(q.cancel(1, 1), Err(STALE));
        assert_eq!(q.abort(r, id, 1), Err(STALE));
    })
}

#[test]
fn deadline_shutdown_and_revocation_drain() {
    fixture(|q, r| {
        let timed = |cookie| {
            let mut s = sq(cookie);
            s[16] = 5;
            s
        };
        assert_eq!(q.submit(1, 0, 1, 5, |_| timed(1)), Reply(TIMEOUT, 0, 0));
        q.submit(
            1,
            0,
            3,
            4,
            |i| if i < 2 { timed(1 + i as u64) } else { sq(3) },
        );
        let mut b = [0; 1024];
        q.take(r, 1, 4, &mut b).unwrap();
        let id = word(&b, 32);
        q.expire(5);
        assert_eq!(q.check(r, id, 5), Ok(Reply(0, 3, 5)));
        let t = q.sender.revoke(5, 1).unwrap();
        assert_eq!(q.sender.progress(5, t), Err(AGAIN));
        assert_eq!(q.submit(1, 3, 1, 6, |_| sq(4)), Reply(REVOKED, 0, 3));
        q.begin_shutdown(r).unwrap();
        assert!(!q.drained());
        assert_eq!(q.take(r, 1, 6, &mut b), Err(CLOSED));
        q.abort(r, id, 2).unwrap();
        assert!(q.drained());
        q.sender.progress(5, t).unwrap();
        q.sender.finish(5, t).unwrap();
        for (i, status) in [TIMEOUT, CLOSED, UNKNOWN].into_iter().enumerate() {
            let e = q.completion(i as u64).unwrap();
            assert_eq!(word(e, 8) as i64, status);
            assert!(zero(&e[16..32]) && zero(&e[64..]));
        }
    })
}

#[test]
fn race_replies_cancel_and_abort() {
    fixture(|q, r| {
        let mut b = [0; 1024];
        q.submit(1, 0, 1, 0, |_| sq(1));
        q.take(r, 1, 0, &mut b).unwrap();
        let id = word(&b, 32);
        let guard = Mutex::new(q);
        thread::scope(|scope| {
            let a = scope.spawn(|| guard.lock().unwrap().abort(r, id, 1));
            let b = scope.spawn(|| guard.lock().unwrap().reply(r, id, 1, 2, 0, None));
            let c = scope.spawn(|| guard.lock().unwrap().cancel(1, 1));
            let d = scope.spawn(|| guard.lock().unwrap().reply(r, id, 2, 3, 0, None));
            let results = [a.join().unwrap(), b.join().unwrap(), d.join().unwrap()];
            assert_eq!(results.iter().filter(|x| x.is_ok()).count(), 1);
            assert_eq!(results.iter().filter(|x| **x == Err(STALE)).count(), 2);
            assert!(matches!(c.join().unwrap(), Ok(()) | Err(STALE)));
        });
        assert_eq!(guard.into_inner().unwrap().cursors(), (1, 0, 1, 2));
    })
}

#[test]
fn reserve_sequence_before_admission() {
    fixture(|q, _| {
        q.completion.seq = u64::MAX - 1;
        assert_eq!(
            q.submit(1, 0, 2, 0, |i| sq(i as u64 + 1)),
            Reply(EXHAUSTED, 1, 1)
        );
        q.cancel(1, 1).unwrap();
        assert_eq!(q.completion.seq, u64::MAX);
        assert_eq!(q.cursors(), (1, 0, 1, 2));
    })
}

#[test]
fn coalesced_notification_single_consumer_and_wait_generation() {
    let mut a = Space::<4>::new(1);
    a.install(1, 7, 7, WAIT | SIGNAL, false).unwrap();
    let mut n = Notification::<2>::new(7);
    assert_eq!(n.signal(&a, 1, 3, 4), Err(DENIED));
    assert_eq!(n.signal(&a, 1, 3, 0), Err(INVALID));
    let Wait::Sleeping(x) = n.wait(&a, 1, 1, 1, 5, 0).unwrap() else {
        panic!()
    };
    let Wait::Sleeping(y) = n.wait(&a, 1, 1, 1, 5, 0).unwrap() else {
        panic!()
    };
    assert_eq!(n.signal(&a, 1, 3, 3), Ok(2));
    assert_eq!(n.signal(&a, 1, 3, 2), Ok(3));
    assert_eq!(n.resume(x, 6, true), Ok(Reply(0, 1, 2)));
    assert_eq!(n.resume(y, 6, false), Ok(Reply(0, 0, 2)));
    assert_eq!(n.peek(&a, 1), Ok(Reply(0, 2, 3)));
    assert_eq!(n.wait(&a, 1, 1, 1, 0, 6), Ok(Wait::Ready(Reply(0, 0, 3))));
    assert_eq!(n.wait(&a, 1, 3, 1, 0, 6), Err(AGAIN));
    let Wait::Sleeping(z) = n.wait(&a, 1, 3, 1, 7, 6).unwrap() else {
        panic!()
    };
    assert_eq!(n.resume(x, 7, true), Err(STALE));
    assert_eq!(n.resume(z, 7, false), Ok(Reply::error(TIMEOUT)));
    assert_eq!(n.resume(z, 7, true), Err(STALE));
}

#[test]
fn short_rendezvous_never_crosses_an_ordinary_arrival() {
    fixture(|q, r| {
        let args = [3, 10, 20, 41];
        let wait = q.accept(r, 0, 10, 0).unwrap();
        assert_eq!(q.short(1, args, 1, 0, r, wait), Err(AGAIN));
        assert_eq!(q.short(1, args, 0, 10, r, wait), Err(AGAIN));
        assert_eq!(q.poll_accept(wait, 10, false), Ok(Some(TIMEOUT)));
        let next = q.accept(r, 0, 20, 10).unwrap();
        assert_eq!(q.short(1, args, 0, 10, r, wait), Err(AGAIN));
        assert_eq!(q.submit(1, 0, 1, 10, |_| sq(41)), Reply(0, 1, 1));
        q.cancel(1, 41).unwrap();
        assert_eq!(q.short(1, args, 0, 10, r, next), Err(AGAIN));
        assert_eq!(q.poll_accept(next, 10, false), Ok(Some(AGAIN)));
        let next = q.accept(r, 0, 20, 10).unwrap();
        let id = q.short(1, args, 0, 10, r, next).unwrap()[2];
        assert_eq!(q.resume_short(), Ok(Reply(-16, 41, 1)));
        assert_eq!(q.collect_short(1, 41), Err(AGAIN));
        assert_eq!(q.cancel(1, 41), Err(STALE));
        q.cancel_short(1, 41).unwrap();
        assert_eq!(q.check(r, id, 10), Ok(Reply(0, 1, u64::MAX)));
        assert_eq!(q.reply(r, id, 0, 0, 1, None), Err(INVALID));
        assert_eq!(q.abort(Receiver { principal: 77, ..r }, id, 1), Err(DENIED));
        assert_eq!(q.abort(r, id, 1), Ok(()));
        assert_eq!(q.reply(r, id, 0, 0, 0, None), Err(STALE));
        assert_eq!(q.collect_short(2, 41), Err(STALE));
        assert_eq!(q.collect_short(1, 41), Ok(Reply::error(CANCELLED)));
        assert_eq!(q.collect_short(1, 41), Err(STALE));
        assert_eq!(q.cursors(), (1, 0, 1, 3));
        assert_eq!(q.completion.seq, 3);
    })
}

#[test]
fn a_direct_lease_reserves_the_last_window_event_until_it_settles() {
    fixture(|q, r| {
        q.event_seq = u64::MAX - 1;
        let token = q.accept(r, 0, 20, 0).unwrap();
        let id = q.short(1, [3, 10, 20, 41], 0, 0, r, token).unwrap()[2];
        assert_eq!(q.submit(1, 0, 1, 0, |_| sq(1)), Reply(EXHAUSTED, 0, 0));
        assert_eq!(q.resume_short(), Ok(Reply(-16, 41, 1)));
        q.abort(r, id, 1).unwrap();
        assert_eq!(q.cursors(), (0, 0, 0, u64::MAX));
        assert_eq!(q.completion.seq, 2);
        assert_eq!(q.collect_short(1, 41), Ok(Reply::error(CANCELLED)));
        assert_eq!(q.submit(1, 0, 1, 0, |_| sq(1)), Reply(EXHAUSTED, 0, 0));
    })
}

#[test]
fn competing_receivers_cannot_duplicate_delivery() {
    fixture(|q, r| {
        assert_eq!(q.submit(1, 0, 1, 0, |_| sq(1)), Reply(0, 1, 1));
        let guard = Mutex::new(q);
        thread::scope(|scope| {
            let receive = |owner| {
                let mut b = [0; 1024];
                let result = guard.lock().unwrap().take(
                    Receiver {
                        principal: owner,
                        ..r
                    },
                    1,
                    0,
                    &mut b,
                );
                (owner, result, word(&b, 32))
            };
            let a = scope.spawn(move || receive(1));
            let b = scope.spawn(move || receive(2));
            let mut outcomes = [a.join().unwrap(), b.join().unwrap()];
            outcomes.sort_by_key(|v| v.1.is_err());
            let (owner, success, id) = outcomes[0];
            assert_eq!(success, Ok(Reply(0, 1, 0)));
            assert_eq!(outcomes[1].1, Err(AGAIN));
            let mut q = guard.lock().unwrap();
            assert_eq!(
                q.reply(
                    Receiver {
                        principal: 3 - owner,
                        ..r
                    },
                    id,
                    0,
                    0,
                    0,
                    None
                ),
                Err(DENIED)
            );
            q.reply(
                Receiver {
                    principal: owner,
                    ..r
                },
                id,
                0,
                0,
                0,
                None,
            )
            .unwrap();
            assert_eq!(q.cursors(), (1, 0, 1, 2));
        });
    })
}

#[test]
fn all_cancel_take_reply_abort_shutdown_orders_have_one_terminal() {
    // Independent state model over all 120 linearizations of five contenders.
    fn permute(ops: &mut [u8; 5], at: usize) {
        if at < ops.len() {
            for i in at..ops.len() {
                ops.swap(i, at);
                permute(ops, at + 1);
                ops.swap(i, at);
            }
            return;
        }
        fixture(|q, r| {
            let mut out = [0; 1024];
            let mut id = 0;
            let mut expected = None;
            q.submit(1, 0, 1, 1, |_| sq(13));
            for op in ops {
                match op {
                    0 => {
                        let result = q.take(r, 1, 1, &mut out);
                        if expected.is_none() {
                            assert_eq!(result, Ok(Reply(0, 1, 0)));
                            id = word(&out, 32);
                            assert_ne!(id, 0);
                        } else {
                            assert!(result.is_err())
                        }
                    }
                    1 => {
                        let result = q.cancel(1, 13);
                        assert_eq!(result.is_ok(), expected.is_none());
                        if id == 0 {
                            expected.get_or_insert(CANCELLED);
                        }
                    }
                    2 | 3 => {
                        let result = if *op == 2 {
                            q.reply(r, id, 1, 2, 0, None)
                        } else {
                            q.abort(r, id, 2)
                        };
                        if expected.is_none() && id != 0 {
                            assert_eq!(result, Ok(()));
                            expected = Some(if *op == 2 { 0 } else { UNKNOWN });
                        } else {
                            assert_eq!(result, Err(STALE))
                        }
                    }
                    _ => {
                        q.begin_shutdown(r).unwrap();
                        if id == 0 {
                            expected.get_or_insert(CLOSED);
                        }
                    }
                }
                assert_eq!(q.tail, u64::from(expected.is_some()));
            }
            if expected.is_none() {
                q.abort(r, id, 1).unwrap();
                expected = Some(CANCELLED);
            }
            assert!(q.drained());
            assert_eq!(q.cursors(), (1, 0, 1, 2));
            assert_eq!(word(q.completion(0).unwrap(), 8) as i64, expected.unwrap());
        })
    }
    permute(&mut [0, 1, 2, 3, 4], 0)
}

#[test]
fn full_payload_and_replay_after_recycling_every_slot() {
    fixture(|q, r| {
        let mut out = [0; 1024];
        let mut last_id = 0;
        for seq in 0..65 {
            assert_eq!(
                q.submit(1, seq, 1, 0, |i| {
                    assert_eq!(i, seq as usize % 16);
                    let mut s = sq(u64::MAX);
                    s[44] = 64;
                    s[64..].fill(0xff);
                    s
                }),
                Reply(0, 1, seq + 1)
            );
            q.take(r, 1, 0, &mut out).unwrap();
            let id = word(&out, 32);
            assert!(id > last_id);
            assert_eq!(q.abort(r, last_id, 1), Err(STALE));
            assert_eq!(&out[96..160], &[0xff; 64]);
            q.reply(r, id, 0, seq, 0, None).unwrap();
            assert_eq!(q.ack(1, seq + 1), Ok(Reply(0, seq + 1, seq + 1)));
            last_id = id;
        }
        *q.replies = u64::MAX;
        assert_eq!(q.submit(1, 65, 1, 0, |_| sq(12)), Reply(EXHAUSTED, 0, 65));
        assert_eq!(q.cursors(), (65, 65, 65, 66));
    })
}
