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
