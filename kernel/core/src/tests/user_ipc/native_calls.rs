use super::*;
use crate::cspace::BUSY;
use crate::ipc::native::{CALL_FEATURE, Dispatch, Execution};
use Dispatch::{Deliver, Park, Return};

fn run(enabled: bool, test: impl FnOnce(&BootInfo<'_>, &mut Pair<'_>, &mut [TestWindow; 2])) {
    let (mut data, mut entry) = fixture(TARGETS[1]);
    set(&mut data, 24, CALL_FEATURE);
    if enabled {
        entry.supported = CALL_FEATURE;
    }
    let boot = BootInfo::parse(&data, entry).unwrap();
    let mut sender = Sender.space().unwrap();
    let mut replies = 70;
    let mut pair = Pair::new(&mut sender, &mut replies).unwrap();
    let mut windows = core::array::from_fn(|_| TestWindow {
        sqe: [0; 128],
        control: [0xaa; 1024],
    });
    test(&boot, &mut pair, &mut windows);
}

fn send(
    boot: &BootInfo<'_>,
    pair: &mut Pair<'_>,
    windows: &mut [TestWindow; 2],
    role: UserRole,
    request: Request,
    until: u64,
) -> Dispatch {
    let [sender, receiver] = windows;
    pair.scheduled(
        boot,
        role,
        request,
        Execution {
            ticks: 100,
            cpu: 0,
            receiver_until_ns: until,
        },
        sender,
        receiver,
    )
}

fn accept(deadline: u64) -> Request {
    call(RECEIVE_HANDLE, 0x615, [deadline, 0, 0, 0])
}
fn invoke_call() -> Request {
    call(SEND_HANDLE, 0x60f, [7, 11, 22, 33])
}
fn error(code: i64) -> Dispatch {
    Return(Reply::error(code))
}

#[test]
fn native_call_requires_feature_and_authority() {
    run(false, |boot, pair, windows| {
        for (role, req, code) in [
            (Sender, invoke_call(), UNSUPPORTED),
            (Receiver, accept(0), UNSUPPORTED),
            (Sender, call(USER_SELF, 0x517, [0; 4]), UNSUPPORTED),
            (Sender, call(USER_SELF, 0x518, [0; 4]), UNSUPPORTED),
            (Sender, call(SEND_HANDLE, 0x615, [0; 4]), DENIED),
            (Receiver, call(RECEIVE_HANDLE, 0x60f, [0; 4]), DENIED),
            (Sender, call(USER_SELF, 0x60f, [0; 4]), WRONG_TYPE),
            (Sender, call(SEND_HANDLE, 0x60f | 1 << 32, [0; 4]), INVALID),
        ] {
            assert_eq!(send(boot, pair, windows, role, req, 2000), error(code));
        }
        assert_eq!(pair.parked(Receiver), None);
        assert!(windows.iter().all(|w| w.control == [0xaa; 1024]));
    })
}

#[test]
fn native_call_wait_deadline_cancellation_and_earlier_ordinary_work() {
    run(true, |boot, pair, windows| {
        assert_eq!(boot.now_ns(100), 1000);
        for (deadline, code) in [(0, AGAIN), (999, -12), (1000, -12)] {
            assert_eq!(
                send(boot, pair, windows, Receiver, accept(deadline), u64::MAX),
                error(code)
            );
        }
        assert_eq!(
            send(boot, pair, windows, Sender, invoke_call(), u64::MAX),
            error(AGAIN)
        );
        assert_eq!(send(boot, pair, windows, Receiver, accept(1100), 0), Park);
        assert_eq!(pair.parked(Receiver), Some(1100));
        assert_eq!(
            send(boot, pair, windows, Receiver, accept(1200), 0),
            error(BUSY)
        );
        assert_eq!(pair.poll(Receiver, 1099, false), None);
        assert_eq!(pair.poll(Receiver, 1100, false), Some(Reply::error(-12)));
        assert_eq!(send(boot, pair, windows, Receiver, accept(1200), 0), Park);
        assert_eq!(pair.poll(Receiver, 1000, true), Some(Reply::error(-13)));
        assert_eq!(send(boot, pair, windows, Receiver, accept(1300), 0), Park);
        for until in [0, 999, 1000] {
            assert_eq!(
                send(boot, pair, windows, Sender, invoke_call(), until),
                error(AGAIN)
            );
        }
        assert_eq!(windows[1].control, [0xaa; 1024]);
        set(&mut windows[0].sqe, 0, SEND_HANDLE);
        set(&mut windows[0].sqe, 8, 71);
        assert_eq!(
            send(
                boot,
                pair,
                windows,
                Sender,
                call(USER_SELF, 0x510, [1, 0, 1, 0]),
                2000
            ),
            Return(Reply(0, 1, 1))
        );
        assert_eq!(pair.poll(Receiver, 1000, false), Some(Reply::error(AGAIN)));
        assert_eq!(
            send(boot, pair, windows, Receiver, accept(1500), 0),
            error(AGAIN)
        );
        assert_eq!(
            send(boot, pair, windows, Sender, invoke_call(), 2000),
            error(AGAIN)
        );
    })
}

#[test]
fn native_registers_control_and_one_shot_result_follow_the_two_contexts() {
    for early in [false, true] {
        run(true, |boot, pair, windows| {
            let result = Reply(0, 0, 66);
            let before = pair.cursors();
            let call_self = |op, deadline| call(USER_SELF, op, [1, 71, deadline, 0]);
            assert_eq!(
                send(boot, pair, windows, Receiver, accept(u64::MAX), 0),
                Park
            );
            assert_eq!(
                send(boot, pair, windows, Sender, invoke_call(), 2000),
                Deliver(Reply(0, 71, 7))
            );
            assert_eq!(pair.parked(Receiver), None);
            assert_eq!(pair.parked(Sender), Some(u64::MAX));
            assert_eq!(windows[0].control, [0xaa; 1024]);
            let rx = &windows[1].control;
            assert_eq!(
                &rx[..16],
                b"GIC1\x01\x00\x00\x00\x15\x06\x00\x00\x80\x00\x01\x00"
            );
            for (i, field) in [71, 0, 2, 1, 0x1001, 1, 0x1003, 1, 7, 11, 22, 33]
                .into_iter()
                .enumerate()
            {
                assert_eq!(word(rx, 32 + i * 8), field);
            }
            assert_eq!(pair.poll(Sender, 1000, false), None);
            if early {
                assert_eq!(pair.poll(Sender, 1000, true), Some(Reply(-16, 71, 2)));
                assert_eq!(
                    send(boot, pair, windows, Sender, invoke_call(), 2000),
                    error(BUSY)
                );
                assert_eq!(
                    send(boot, pair, windows, Sender, call_self(0x517, 0), 0),
                    error(AGAIN)
                );
                assert_eq!(
                    send(boot, pair, windows, Sender, call_self(0x517, 1050), 0),
                    Park
                );
                assert_eq!(pair.poll(Sender, 1050, false), Some(Reply::error(-12)));
                assert_eq!(
                    send(boot, pair, windows, Receiver, call_self(0x518, 0), 0),
                    error(STALE)
                );
                assert_eq!(
                    send(boot, pair, windows, Sender, call_self(0x518, 0), 0),
                    Return(Reply(0, 0, 0))
                );
                assert_eq!(
                    send(
                        boot,
                        pair,
                        windows,
                        Receiver,
                        call(RECEIVE_HANDLE, 0x603, [71, 0, 0, 0]),
                        0
                    ),
                    Return(Reply(0, 1, u64::MAX))
                );
                assert_eq!(
                    send(boot, pair, windows, Sender, call_self(0x517, u64::MAX), 0),
                    Park
                );
            }
            assert_eq!(pair.cursors(), before);
            let reply = call(RECEIVE_HANDLE, 0x602, [71, 0, 66, 0]);
            assert_eq!(
                send(boot, pair, windows, Receiver, reply, 0),
                Return(Reply(0, 0, 0))
            );
            assert_eq!(pair.poll(Sender, 1100, true), Some(result));
            assert_eq!(pair.poll(Sender, 1100, true), None);
            assert_eq!(
                send(boot, pair, windows, Sender, call_self(0x517, 0), 0),
                error(STALE)
            );
            assert_eq!(send(boot, pair, windows, Receiver, reply, 0), error(STALE));
            assert_eq!(pair.cursors(), (0, 0, 0, if early { 2 } else { 1 }));
        })
    }
}

#[test]
fn retiring_receiver_resolves_unknown_and_exit_disallows_reuse() {
    run(true, |boot, pair, windows| {
        assert_eq!(
            send(boot, pair, windows, Receiver, accept(u64::MAX), 0),
            Park
        );
        assert_eq!(
            send(boot, pair, windows, Sender, invoke_call(), 2000),
            Deliver(Reply(0, 71, 7))
        );
        pair.retire(Receiver).unwrap();
        assert_eq!(pair.retire(Receiver), Err(STALE));
        assert_eq!(
            send(boot, pair, windows, Receiver, accept(u64::MAX), 0),
            error(STALE)
        );
        assert_eq!(pair.poll(Sender, 1000, false), Some(Reply::error(-20)));
        assert_eq!(
            send(boot, pair, windows, Sender, invoke_call(), 2000),
            error(AGAIN)
        );
    });
}

fn listen(end: u64) -> Request {
    call(RECEIVE_HANDLE, 0x60e, [end, 0, 0, 0])
}

fn short() -> Request {
    call(
        crate::ipc::native::TAGGED_SEND_HANDLE,
        0x60d,
        [3, 10, 20, 41],
    )
}

#[test]
fn short_admission_needs_a_live_local_waiter_and_exclusive_slot() {
    use crate::ipc::native::TAGGED_SEND_HANDLE as TAGGED;
    run(true, |boot, pair, w| {
        let grant = pair.invoke(boot, Sender, call(0x48, 1, [0; 4]), 100, &mut w[0]);
        assert_eq!(grant, Reply::error(BAD_HANDLE));
        for (req, code) in [
            (call(TAGGED, 0x60d, [1 << 32, 0, 0, 41]), -8),
            (call(TAGGED, 0x60d, [3, 10, 20, 0]), INVALID),
            (call(TAGGED, 0x60e, [2000, 0, 0, 0]), DENIED),
            (call(TAGGED, 0x60d | (1 << 32), [3, 10, 20, 41]), INVALID),
            (call(USER_SELF, 0x516, [1, 41, 1, 0]), INVALID),
            (short(), AGAIN),
        ] {
            assert_eq!(send(boot, pair, w, Sender, req, 2000), error(code));
        }
        assert_eq!(send(boot, pair, w, Receiver, accept(1500), 0), Park);
        assert_eq!(send(boot, pair, w, Sender, short(), 2000), error(AGAIN));
        assert_eq!(pair.poll(Receiver, 1500, false), Some(Reply::error(-12)));
        assert_eq!(send(boot, pair, w, Receiver, listen(2000), 0), Park);
        assert_eq!(
            send(boot, pair, w, Sender, invoke_call(), 2000),
            error(AGAIN)
        );
        for until in [0, 999, 1000] {
            assert_eq!(send(boot, pair, w, Sender, short(), until), error(AGAIN));
        }
        let [s, r] = w;
        assert_eq!(
            pair.scheduled(
                boot,
                Sender,
                short(),
                Execution {
                    ticks: 100,
                    cpu: 1,
                    receiver_until_ns: 2000
                },
                s,
                r
            ),
            error(AGAIN)
        );
        assert_eq!(pair.parked(Receiver), Some(2000));
        assert_eq!(
            send(boot, pair, w, Sender, short(), 2000),
            Dispatch::Short([0, 9, 71, 3, 10, 20])
        );
        assert_eq!(pair.poll(Sender, 1050, true), Some(Reply(-16, 41, 1)));
        for req in [short(), invoke_call()] {
            assert_eq!(send(boot, pair, w, Sender, req, 2000), error(BUSY));
        }
        assert_eq!(pair.cursors(), (0, 0, 0, 1));
    });
}

#[test]
fn short_six_register_return_never_touches_control_and_timeout_is_non_consuming() {
    for early in [false, true] {
        // Short is a base service even when optional Endpoint.Call is absent.
        run(false, |boot, pair, w| {
            let settle = |op, end| call(USER_SELF, op, [1, 41, end, 0]);
            let reply = call(RECEIVE_HANDLE, 0x602, [71, 0, 30, 0]);
            assert_eq!(send(boot, pair, w, Receiver, listen(u64::MAX), 0), Park);
            assert_eq!(
                send(boot, pair, w, Sender, short(), 2000),
                Dispatch::Short([0, 9, 71, 3, 10, 20])
            );
            assert!(w.iter().all(|window| window.control == [0xaa; 1024]));
            assert_eq!(pair.poll(Sender, 1000, false), None);
            if early {
                assert_eq!(pair.poll(Sender, 1050, true), Some(Reply(-16, 41, 1)));
                for (request, code) in [
                    (settle(0x515, 0), AGAIN),
                    (settle(0x515, 1), -12),
                    (call(USER_SELF, 0x515, [2, 41, 0, 0]), STALE),
                    (call(USER_SELF, 0x516, [1, 71, 0, 0]), STALE),
                ] {
                    assert_eq!(send(boot, pair, w, Sender, request, 0), error(code));
                }
                assert_eq!(send(boot, pair, w, Sender, settle(0x515, 1300), 0), Park);
                assert_eq!(pair.poll(Sender, 1200, false), None);
                assert_eq!(pair.poll(Sender, 1300, false), Some(Reply::error(-12)));
                assert_eq!(
                    send(boot, pair, w, Sender, settle(0x516, 0), 0),
                    Return(Reply(0, 0, 0))
                );
                assert_eq!(
                    send(
                        boot,
                        pair,
                        w,
                        Receiver,
                        call(RECEIVE_HANDLE, 0x603, [71, 0, 0, 0]),
                        0
                    ),
                    Return(Reply(0, 1, u64::MAX))
                );
                assert_eq!(
                    send(boot, pair, w, Sender, settle(0x515, u64::MAX), 0),
                    Park
                );
            }
            assert_eq!(
                send(boot, pair, w, Receiver, reply, 0),
                Return(Reply(0, 0, 0))
            );
            assert_eq!(pair.poll(Sender, 1400, true), Some(Reply(0, 0, 30)));
            assert_eq!(pair.poll(Sender, 1400, true), None);
            assert_eq!(
                send(boot, pair, w, Sender, settle(0x515, 0), 0),
                error(STALE)
            );
            assert_eq!(send(boot, pair, w, Receiver, reply, 0), error(STALE));
            assert_eq!(pair.cursors(), (0, 0, 0, if early { 2 } else { 1 }));
            assert!(w.iter().all(|window| window.control == [0xaa; 1024]));
        });
    }
}

#[test]
fn short_ordinary_wake_and_both_retirement_orders_are_terminal() {
    run(true, |boot, pair, w| {
        assert_eq!(send(boot, pair, w, Receiver, listen(u64::MAX), 0), Park);
        set(&mut w[0].sqe, 0, SEND_HANDLE);
        set(&mut w[0].sqe, 8, 41);
        assert_eq!(
            send(
                boot,
                pair,
                w,
                Sender,
                call(USER_SELF, 0x510, [1, 0, 1, 0]),
                0
            ),
            Return(Reply(0, 1, 1))
        );
        assert_eq!(pair.poll(Receiver, 1100, false), Some(Reply::error(AGAIN)));
        assert_eq!(
            send(boot, pair, w, Receiver, listen(u64::MAX), 0),
            error(AGAIN)
        );
    });
    for first in [Receiver, Sender] {
        run(true, |boot, pair, w| {
            assert_eq!(send(boot, pair, w, Receiver, listen(u64::MAX), 0), Park);
            assert_eq!(
                send(boot, pair, w, Sender, short(), 2000),
                Dispatch::Short([0, 9, 71, 3, 10, 20])
            );
            assert_eq!(pair.poll(Sender, 1050, true), Some(Reply(-16, 41, 1)));
            pair.retire(first).unwrap();
            if first == Sender {
                let reply = call(RECEIVE_HANDLE, 0x602, [71, 0, 30, 0]);
                assert_eq!(
                    send(boot, pair, w, Receiver, reply, 0),
                    Return(Reply(0, 0, 0))
                );
                assert_eq!(pair.cursors(), (0, 0, 0, 1));
                pair.retire(Receiver).unwrap();
            } else {
                let collect = call(USER_SELF, 0x515, [1, 41, 0, 0]);
                assert_eq!(send(boot, pair, w, Sender, collect, 0), error(-20));
                assert_eq!(send(boot, pair, w, Sender, collect, 0), error(STALE));
                pair.retire(Sender).unwrap();
            }
            assert_eq!(pair.poll(Sender, 1200, true), None);
        });
    }
}
