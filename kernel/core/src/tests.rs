//! Frozen §13 sample encoded independently of the boot producer and the parser.

use super::{boot::*, invoke::*};

const P: u64 = 0x8020_0000;
const V: u64 = 0xffff_ffff_8000_0000;
const TARGETS: [(u16, u8, u8, u32, u64); 4] = [
    (62, 12, 48, 1, 3_000_000_000),
    (183, 12, 48, 2, 100_000_000),
    (243, 12, 39, 3, 10_000_000),
    (258, 14, 48, 4, 100_000_000),
];

fn set(data: &mut [u8], start: usize, value: u64) {
    data[start..start + 8].copy_from_slice(&value.to_le_bytes());
}
fn word(data: &[u8], start: usize) -> u64 {
    u64::from_le_bytes(data[start..start + 8].try_into().unwrap())
}

fn fixture(
    (machine, page_shift, va_bits, clock, frequency): (u16, u8, u8, u32, u64),
) -> ([u8; 848], Entry) {
    let g = 1u64 << page_shift;
    let mut data = [0u8; 848];
    data[..14].copy_from_slice(&[0x47, 0x42, 0x49, 0x31, 1, 0, 0, 0, 0x50, 3, 0, 0, 0, 1]);
    data[14..16].copy_from_slice(&machine.to_le_bytes());
    for (offset, value) in [
        (32, P + 0x400000),
        (40, V + 0x400000),
        (48, V),
        (64, P),
        (72, V),
        (80, 0x200000),
        (88, P + 0x200000),
        (112, frequency),
        (120, 1),
        (128, 256 + (11 << 32)),
        (136, 784 + (1 << 32)),
        (168, V + 0x100),
        (176, V + 0x4a0000),
        (184, V + 0x4a0000),
        (192, V + 0x4a0000 + g),
        (200, 1_000_000),
        (208, 10_000_000),
        (216, 4 + ((clock as u64) << 32)),
        (224, 0x20000),
        (792, 3 << 32),
        (808, V + 0x440000),
        (816, 0x20000),
        (824, V + 0x440000),
        (832, 0x40000),
    ] {
        set(&mut data, offset, value);
    }
    data[164..168].copy_from_slice(&[page_shift, va_bits, 48, 1]);
    for (i, (offset, size, kind, flags)) in [
        (0, 0x100000, 2, 5u64),
        (0x100000, 0x100000, 2, 3),
        (0x200000, 0x200000, 4, 3),
        (0x400000, g, 3, 1),
        (0x420000, 0x20000, 5, 3),
        (0x440000, 0x40000, 5, 3),
        (0x480000, 0x20000, 5, 3),
        (0x4a0000, g, 5, 3),
        (0x4a0000 + g, g, 5, 1),
        (0x500000, 0xb00000, 6, 3),
        (0x1000000, 0x4000000, 1, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let pos = 256 + 48 * i;
        set(&mut data, pos, P + offset);
        if flags != 0 {
            set(&mut data, pos + 8, V + offset);
        }
        set(&mut data, pos + 16, size);
        set(&mut data, pos + 24, kind + (flags << 32));
    }
    let entry = Entry {
        va: V + 0x400000,
        bytes: 848,
        magic: MAGIC,
        hwid: 0,
        machine,
        pc: V,
        sp: V + 0x440000,
        root_pa: P + 0x200000,
        page_shift,
        va_bits,
        supported: 0,
    };
    (data, entry)
}

#[test]
fn four_frozen_handoffs_produce_the_exact_initial_directory() {
    for target in TARGETS {
        let (data, entry) = fixture(target);
        let info = BootInfo::parse(&data, entry).unwrap();
        let mut rx = [0xcc; 16384];
        let bytes = info.window_bytes() as usize;
        info.initialize_rx(&mut rx[..bytes], V + 0x200).unwrap();
        assert_eq!(&rx[..4], b"GQR1");
        assert_eq!(&rx[256..260], b"GST1");
        assert_eq!(word(&rx, 328), 2);
        assert_eq!(word(&rx, 376), V + 0x200);
        assert!(rx[384..bytes].iter().all(|&v| v == 0));
        let mut control = [0xcc; 1024];
        let mut initial = crate::cspace::Space::new(1);
        info.install_first(&mut initial).unwrap();
        let req = |start| Request {
            number: INVOKE,
            handle: ADMIN,
            method: 0x401,
            args: [start, 10, 0, 0],
        };
        assert_eq!(
            info.invoke(Context::First(&mut initial), req(0), 0, &mut control),
            Reply(0, 2, 2)
        );
        assert_eq!(&control[..4], b"GIC1");
        assert_eq!(word(&control, 8), 0x401 | (224 << 32) | (2 << 48));
        assert_eq!(word(&control, 32), 0x10001);
        assert_eq!(word(&control, 40), 10);
        assert_eq!(word(&control, 64), 0x8120_0000);
        assert_eq!(word(&control, 72), 0x400_0000);
        assert_eq!(word(&control, 128), 0x40006);
        assert!(control[224..].iter().all(|&b| b == 0));
        let expected = control;
        assert_eq!(
            info.invoke(Context::First(&mut initial), req(0), 0, &mut control),
            Reply(0, 2, 2)
        );
        assert_eq!(control, expected);
        assert_eq!(
            info.invoke(Context::First(&mut initial), req(2), 0, &mut control),
            Reply(0, 0, 2)
        );
        assert_eq!(word(&control, 8), 0x401 | (32 << 32));
        let empty = control;
        assert_eq!(
            info.invoke(Context::First(&mut initial), req(3), 0, &mut control),
            Reply::error(RANGE)
        );
        assert_eq!(control, empty);
    }
}

#[test]
fn each_malformed_handoff_is_rejected_before_publication() {
    for target in TARGETS {
        let (data, entry) = fixture(target);
        for bad in [
            Entry { magic: 0, ..entry },
            Entry {
                bytes: 840,
                ..entry
            },
            Entry {
                sp: entry.sp - 16,
                ..entry
            },
            Entry {
                root_pa: 0,
                ..entry
            },
            Entry { va: 0, ..entry },
        ] {
            assert!(BootInfo::parse(&data, bad).is_err());
        }
        for (offset, value) in [
            (136, 256 + (1 << 32)),
            (200, 0),
            (192, V + 0x4a0000),
            (280, 2 + (7 << 32)),
            (16, 128),
            (128, u64::MAX),
            (256, u64::MAX - 4095),
            (224, 4096),
            (232, 1),
            (296, 1 << 63),
            (208, 500_000),
            (176, 0),
        ] {
            let mut bad = data;
            set(&mut bad, offset, value);
            assert!(
                BootInfo::parse(&bad, entry).is_err(),
                "accepted {offset} on {}",
                entry.machine
            );
        }
    }
}

#[test]
fn native_query_and_error_priority_match_user_vectors() {
    let (data, entry) = fixture(TARGETS[2]);
    let info = BootInfo::parse(&data, entry).unwrap();
    let mut space = UserRole::Sender.space().unwrap();

    let mut control = [0xcc; 1024];
    for (number, method, h, expected) in [
        (INVOKE, 1, 0x42, Reply(0, 2, 1)),
        (0, 0xff, 0, Reply::error(NO_CALL)),
        (INVOKE, 0xff, 0, Reply::error(NO_METHOD)),
        (INVOKE, 1, ADMIN, Reply::error(BAD_HANDLE)),
        (INVOKE, 0x101, 0x42, Reply::error(WRONG_TYPE)),
        (INVOKE, 0x203, 0x42, Reply::error(DENIED)),
        (INVOKE, 4, 0x42, Reply(0, 0, 0)),
        (INVOKE, 1, 0x42, Reply::error(BAD_HANDLE)),
        (INVOKE, 4, 0x42, Reply::error(BAD_HANDLE)),
    ] {
        assert_eq!(
            info.invoke(
                Context::User(&mut space, UserRole::Sender),
                Request {
                    number,
                    method,
                    handle: h,
                    args: [0; 4]
                },
                0,
                &mut control
            ),
            expected
        );
    }
    assert_eq!(control, [0xcc; 1024]);
}

mod user_ipc {
    use super::*;
    use crate::cspace::{AGAIN, STALE};
    use crate::ipc::{
        Control, Record,
        native::{Pair, RECEIVE_HANDLE, SEND_HANDLE, Window},
    };
    use UserRole::{Receiver, Sender};

    struct TestWindow {
        sqe: Record,
        control: Control,
    }

    impl Window for TestWindow {
        fn sqe(&self, slot: usize) -> Record {
            assert_eq!(slot, 0);
            self.sqe
        }
        fn input(&self) -> Control {
            panic!("must not copy TX.Control for register-only calls")
        }
        fn output(&mut self) -> &mut Control {
            &mut self.control
        }
    }

    fn call(handle: u64, method: u64, args: [u64; 4]) -> Request {
        Request {
            number: INVOKE,
            handle,
            method,
            args,
        }
    }

    #[test]
    fn shared_handle_numbers_never_share_subject_authority() {
        let (bytes, entry) = fixture(TARGETS[2]);
        let boot = BootInfo::parse(&bytes, entry).unwrap();
        let mut sender = Sender.space().unwrap();
        let mut replies = 0;
        let mut pair = Pair::new(&mut sender, &mut replies).unwrap();
        let mut window = TestWindow {
            sqe: [0; 128],
            control: [0xaa; 1024],
        };
        for (role, h, op, error) in [
            (Sender, RECEIVE_HANDLE, 0x601, BAD_HANDLE),
            (Receiver, SEND_HANDLE, 0x602, BAD_HANDLE),
            (Sender, SEND_HANDLE, 0x601, DENIED),
            (Sender, USER_SELF, 0x601, WRONG_TYPE),
            (Receiver, USER_SELF, 0x510, UNSUPPORTED),
            (Sender, USER_NOTIFY, 0x702 | (1 << 32), INVALID),
            (Sender, USER_SELF, 0x510 | (1 << 32), INVALID),
            (Sender, USER_SELF, 0x511, STALE),
        ] {
            assert_eq!(
                pair.invoke(&boot, role, call(h, op, [0; 4]), 100, &mut window),
                Reply::error(error)
            );
        }
        assert_eq!(pair.cursors(), (0, 0, 0, 1));
        assert_eq!(window.control, [0xaa; 1024]);
        let mut rx = [0; 4096];
        for role in [Sender, Receiver] {
            boot.initialize_user_rx(&mut rx, 0x21000, 0x20000, role)
                .unwrap();
            assert_eq!(word(&rx, 312), role.principal());
            assert_eq!(word(&rx, 296), 0);
            assert_eq!(word(&rx, 376), 0);
            assert_eq!(
                pair.invoke(&boot, role, call(USER_SELF, 2, [0; 4]), 100, &mut window),
                Reply(0, 0, 0)
            );
            assert_eq!(
                word(&window.control, 32),
                ((role.principal() - 1) << 12) + 1
            );
        }
    }

    #[test]
    fn native_take_and_abort_publish_one_completion_to_the_sender() {
        let (bytes, entry) = fixture(TARGETS[1]);
        let boot = BootInfo::parse(&bytes, entry).unwrap();
        let mut sender = Sender.space().unwrap();
        let mut replies = 42;
        let mut pair = Pair::new(&mut sender, &mut replies).unwrap();
        let mut window = TestWindow {
            sqe: [0; 128],
            control: [0; 1024],
        };
        set(&mut window.sqe, 0, SEND_HANDLE);
        set(&mut window.sqe, 8, 123);
        let endpoint = |method, args| call(RECEIVE_HANDLE, method, args);
        let own = |method, args| call(USER_SELF, method, args);
        let wait = |deadline| call(USER_NOTIFY, 0x703, [1, 1, deadline, 0]);
        for (role, req, expected) in [
            (Sender, wait(0), Reply::error(AGAIN)),
            (Sender, wait(1), Reply::error(-12)),
            (Sender, wait(u64::MAX), Reply::error(UNSUPPORTED)),
            (Sender, own(0x510, [1, 0, 1, 0]), Reply(0, 1, 1)),
            (Receiver, endpoint(0x601, [1, 0, 0, 0]), Reply(0, 1, 0)),
            (Receiver, endpoint(0x603, [43, 0, 0, 0]), Reply(0, 0, 0)),
            (Sender, own(0x512, [1, 123, 0, 0]), Reply(0, 0, 0)),
            (Receiver, endpoint(0x603, [43, 0, 0, 0]), Reply(0, 1, 0)),
            (Receiver, endpoint(0x604, [43, 1, 0, 0]), Reply(0, 0, 0)),
            (
                Receiver,
                endpoint(0x602, [43, 0, 0, 0]),
                Reply::error(STALE),
            ),
            (Sender, wait(0), Reply(0, 1, 2)),
        ] {
            assert_eq!(pair.invoke(&boot, role, req, 100, &mut window), expected);
        }
        let cqe = pair.completion(0).unwrap();
        assert_eq!(word(cqe, 0), 123);
        assert_eq!(word(cqe, 8) as i64, -13);
        assert_eq!(word(cqe, 32), 1);
        assert_eq!(pair.cursors(), (1, 0, 1, 2));
    }

    mod native_calls;
}
