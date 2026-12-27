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

#[test]
fn vm1_boot_authority_geometry_and_checked_entry() {
    use crate::hypervisor::{Backing, Trap};
    let (mut data, mut entry) = fixture(TARGETS[1]);
    set(&mut data, 16, 0x808);
    set(&mut data, 24, 0x808);
    assert!(matches!(
        BootInfo::parse(&data, entry),
        Err(Error::Features)
    ));
    entry.supported = 0x808;
    for invalid in [0x800, 0x1008, 0x2000] {
        let mut bad = data;
        set(&mut bad, 16, 0);
        set(&mut bad, 24, invalid);
        assert!(matches!(BootInfo::parse(&bad, entry), Err(Error::Features)));
    }
    let info = BootInfo::parse(&data, entry).unwrap();
    let mut s = crate::cspace::Space::new(1);
    info.install_first(&mut s).unwrap();
    let mut control = [0; 1024];
    let request = |method, args| Request {
        number: INVOKE,
        handle: ADMIN,
        method,
        args,
    };
    assert_eq!(
        info.invoke(
            Context::First(&mut s),
            request(0x401, [2, 1, 0, 0]),
            0,
            &mut control
        ),
        Reply(0, 1, 3)
    );
    let auth = word(&control, 48);
    assert_eq!(word(&control, 32), 0x40007);
    assert_eq!(word(&control, 56), 0x8000f);
    assert_eq!(word(&control, 80), 183);
    assert_eq!(word(&control, 88), 32);
    for (h, i, status) in [
        (ADMIN, 0, DENIED),
        (auth, 0, 0),
        (auth, 1, 0),
        (auth, 2, RANGE),
    ] {
        assert_eq!(
            info.invoke(
                Context::First(&mut s),
                request(0x409, [3, h, i, 0]),
                0,
                &mut control
            )
            .0,
            status
        );
        if h == auth && i == 0 {
            assert_eq!(word(&control, 96), 0x1e150c);
        }
    }
    let b = Backing {
        ram: P + 0x1000000,
        bytes: 0x200000,
        tables: P + 0x1200000,
    };
    assert!(matches!(
        info.lease_vm(&mut s, Backing { tables: b.ram, ..b }),
        Err(RANGE)
    ));
    let mut lease = info.lease_vm(&mut s, b).unwrap();
    let grant = lease.consume(&s).unwrap();
    let mut d = grant.create(1, 100_000_000).unwrap();
    assert!(lease.consume(&s).is_err());
    d.setup(false).unwrap();
    let pc = 0x4000_0000;
    let gen1 = d.configure(0, pc, [0, 0]).unwrap();
    d.gate(1, 0).unwrap();
    d.gate(2, 100).unwrap();
    let r = d.runner(0, gen1).unwrap();
    let mut foreign = r;
    foreign.caller.direct = true;
    assert_eq!(d.begin(foreign, 101), Err(DENIED));
    assert_eq!(d.begin(r, 101), Ok(100_000));
    assert!(d.begin(r, 101).is_err());
    assert_eq!(d.vm.recheck(r), Ok(None));
    assert_eq!(d.settle(foreign, 111), Err(DENIED));
    assert_eq!(d.settle(r, 111), Ok(100));
    assert!(d.settle(r, 111).is_err());
    let exit = d.vm.leave(r, pc, 0, Trap::Budget, 100).unwrap();
    d.complete(r, exit.words[0], 0, 0).unwrap();
    let wait = |d: &mut crate::hypervisor::Domain, now| {
        d.begin(r, now).unwrap();
        assert_eq!(d.vm.recheck(r), Ok(None));
        let elapsed = d.settle(r, now + 10).unwrap();
        d.vm.leave(r, pc, 0, Trap::Wait { event: false }, elapsed)
            .unwrap()
            .words[0]
    };
    let id = wait(&mut d, 120);
    assert_eq!(d.park_wfi(foreign, id), Err(DENIED));
    assert_eq!(d.park_wfi(r, id), Ok(true));
    assert_eq!(d.park_wfi(r, id), Err(crate::cspace::BUSY));
    assert_eq!(d.poll_wfi(foreign, id), Err(DENIED));
    assert_eq!(d.poll_wfi(r, id + 1), Err(crate::cspace::STALE));
    assert_eq!(d.poll_wfi(r, id), Ok(false));
    assert_eq!(d.complete(r, id, 0, 0), Err(crate::cspace::BUSY));
    d.vm.timers(0, gen1, true, false).unwrap();
    d.vm.timers(0, gen1, false, false).unwrap();
    assert_eq!(d.poll_wfi(r, id), Ok(true));
    assert_eq!(d.poll_wfi(r, id), Err(crate::cspace::STALE));
    d.complete(r, id, 0, 0).unwrap();
    let id = wait(&mut d, 135);
    assert_eq!(d.park_wfi(r, id), Ok(true));
    d.gate(3, 0).unwrap();
    d.gate(2, 150).unwrap();
    assert_eq!(d.poll_wfi(r, id), Ok(true));
    d.complete(r, id, 0, 0).unwrap();
    let id = wait(&mut d, 155);
    assert_eq!(d.park_wfi(r, id), Ok(true));
    d.gate(3, 0).unwrap();
    d.gate(4, 0).unwrap();
    assert_eq!(d.poll_wfi(r, id), Err(crate::cspace::STALE));
    lease.release(&mut s).unwrap();
    let mut lease = info.lease_vm(&mut s, b).unwrap();
    s.close(auth).unwrap();
    assert!(lease.consume(&s).is_err());
    lease.release(&mut s).unwrap();
    assert_eq!(
        info.invoke(
            Context::First(&mut s),
            request(0x401, [2, 1, 0, 0]),
            0,
            &mut control
        ),
        Reply(0, 1, 3)
    );
    assert_eq!(word(&control, 32) >> 32, 1);
    assert_eq!(word(&control, 48), 0);
}

#[test]
fn hosted_entry_uses_only_its_registered_views_and_ranged_ram() {
    use crate::carrier::{Hosted, HostedConfig};
    let (mut data, mut entry) = fixture(TARGETS[1]);
    set(&mut data, 16, 1 << 10);
    set(&mut data, 24, 1 << 10);
    entry.supported = 1 << 10;
    let boot = BootInfo::parse(&data, entry).unwrap();
    let mut s = crate::cspace::Space::new(1);
    boot.install_first(&mut s).unwrap();
    let mut rx = [0; 4096];
    let cfg = HostedConfig {
        code: [V + 0x2000000, 4096],
        ro: [V + 0x2001000, 4096],
        data: [V + 0x2002000, 4096],
        stack: [V + 0x3000000, 65536],
        tx: V + 0x3100000,
        rx: V + 0x3101000,
        entry: V + 0x2000000,
        tls: V + 0x2002000,
        invoke_va: V + 0x400,
    };
    let ram = P + 0x1000000;
    let pa = [ram, ram + 0x10000, ram + 0x20000];
    for (bad, e) in [
        ([P, pa[1], pa[2]], DENIED),
        ([ram, ram + 0x2000, pa[2]], crate::cspace::BUSY),
        ([ram, pa[1], pa[2] + 1], RANGE),
        ([ram, pa[1], ram + 0x4000000 - 4096], DENIED),
    ] {
        assert_eq!(
            Hosted::register(&mut s, &boot, &cfg, bad, &mut rx).err(),
            Some(e)
        );
        assert!(rx.iter().all(|v| *v == 0));
    }
    let mut service = Hosted::register(&mut s, &boot, &cfg, pa, &mut rx).unwrap();
    assert!(service.access().is_err());
    let route = crate::carrier::external::Route::install(&mut service, 0x41).unwrap();
    let b = service.enter(&s).unwrap();
    let access = service.access().unwrap();
    let invoke = |handle, method| {
        access.invoke(
            Request {
                number: INVOKE,
                handle,
                method,
                args: [0; 4],
            },
            &boot,
            100,
        )
    };
    assert_eq!(invoke(ADMIN, 0x401), Reply::error(BAD_HANDLE));
    assert_eq!(invoke(b.args[1], 0x401), Reply::error(DENIED));
    assert_eq!(invoke(b.args[1], 1), Reply(0, 4, 1));
    assert_eq!(invoke(b.args[1], 0x408), Reply(0, 1 << 10, 183));
    assert_eq!(invoke(b.args[1], 0x40c), Reply::error(crate::cspace::AGAIN));
    assert_eq!(invoke(b.args[0], 0x408), Reply::error(WRONG_TYPE));
    assert_eq!(invoke(b.args[1], 0x407), Reply(0, 1000, boot.clock_hz()));
    external_faults(&boot, &mut service, &s, route);
    service.leave(&s).unwrap();
    assert!(service.access().is_err());
    service.retire(&mut s).unwrap();
}

fn external_faults(
    boot: &BootInfo<'_>,
    owner: &mut crate::carrier::Hosted,
    space: &crate::cspace::Space<256>,
    route: crate::carrier::external::Route,
) {
    use crate::carrier::external::{External, Layout};
    use crate::cspace::{AGAIN, BUSY, STALE};
    let l = Layout {
        root: 0x100000,
        code: 0x400000,
        tls: 0x401000,
        stack: 0x403000,
        tx: 0x500000,
        rx: 0x501000,
    };
    let mut rx = [0; 4096];
    let mut user =
        External::configure(boot, owner, route, l, [1, 2, 3, 4], 0x403ff0, &mut rx).unwrap();
    assert_eq!(&rx[..4], b"GQR1");
    assert_eq!(&rx[256..260], b"GST1");
    for offset in [40, 72, 120] {
        assert_eq!(word(&rx, 256 + offset), 0);
    }
    assert!(user.run(l.root, 1).is_err());
    user.ready(1).unwrap();
    assert!(user.run(0, 1).is_err());
    let state = user.run(l.root, 1).unwrap();
    assert_eq!(user.request_stop(user.sequence()), Err(BUSY));
    user.save(1, state, false).unwrap();
    assert_eq!(user.request_stop(1), Err(STALE));
    let ticket = user.request_stop(user.sequence()).unwrap();
    assert_eq!(user.run(l.root, 2).err(), Some(BUSY));
    assert_eq!(user.finish_transfer(ticket + 1, space), Err(STALE));
    let (seq, stop) = user.finish_transfer(ticket, space).unwrap();
    assert_ne!(stop, 0);
    assert_eq!(user.finish_transfer(ticket, space), Err(STALE));
    assert!(user.move_stopped(seq, 1, space, boot).is_err());
    assert!(user.run_moved(l.root, 2, 1, space).is_err());
    user.ready(seq).unwrap();
    assert!(user.run(l.root, 1).is_err());
    let mut state = user.run(l.root, 2).unwrap();
    state.context[1] += 4;
    state.context[8 + 16] = (-89i64) as u64;
    user.save(2, state, true).unwrap();
    assert_eq!(user.run(l.root, 3).err(), Some(BUSY));
    let pending = user.request_stop(user.sequence()).unwrap();
    assert_eq!(user.finish_transfer(pending, space), Err(AGAIN));
    assert_eq!(user.request_stop(user.sequence()), Err(BUSY));
    let mut c = [0; 1024];
    let op = |method, args| Request {
        number: INVOKE,
        method,
        handle: 0x41,
        args,
    };
    let take = op(0x610, [0; 4]);
    owner.leave(space).unwrap();
    assert_eq!(user.invoke(owner, take, &mut c).0, DENIED);
    owner.enter(space).unwrap();
    let Reply(status, id, w) = user.invoke(owner, take, &mut c);
    assert_eq!((status, w), (0, 1));
    assert_eq!(word(&c, 32 + 64), l.code);
    assert_eq!(user.invoke(owner, take, &mut c).0, AGAIN);
    let same = [id, 0, 0, 0];
    assert_eq!(
        user.invoke(owner, op(0x612, [id, 512, 16, 0]), &mut c).0,
        RANGE
    );
    assert_eq!(
        user.invoke(owner, op(0x612, [id, 0, 520, 0]), &mut c),
        Reply(0, 520, 520)
    );
    set(&mut c, 32, 0x55);
    assert_eq!(
        user.invoke(owner, op(0x612, [id, 0, 520, 1]), &mut c),
        Reply(0, 520, 520)
    );
    assert_eq!(user.kick(), Ok(2));
    assert_eq!(
        user.invoke(owner, op(0x613, [id, 0, 0, w]), &mut c),
        Reply(AGAIN, 2, 0)
    );
    assert_eq!(user.invoke(owner, op(0x614, same), &mut c), Reply(0, 2, 1));
    assert_eq!(user.invoke(owner, op(0x611, same), &mut c), Reply(0, 2, 0));
    assert_eq!(word(&c, 32 + 24 * 8), (-89i64) as u64);
    let resume = op(0x613, [id, 2, 0, 2]);
    c[8..12].copy_from_slice(&0x613u32.to_le_bytes());
    set(&mut c, 40, V);
    assert_eq!(user.invoke(owner, resume, &mut c).0, INVALID);
    set(&mut c, 40, l.code + 4);
    set(&mut c, 96, 7);
    assert_eq!(user.invoke(owner, resume, &mut c), Reply(0, 0, 0));
    assert_eq!(user.invoke(owner, resume, &mut c).0, STALE);
    assert_eq!(user.run(l.root, 3).err(), Some(BUSY));
    let (seq, _) = user.finish_transfer(pending, space).unwrap();
    user.ready(seq).unwrap();
    let mut state = user.run(l.root, 3).unwrap();
    assert_eq!((state.context[8], state.extended[0]), (7, 0x55));
    state.context[1] += 4;
    user.save(3, state, true).unwrap();
    let Reply(0, next, seq) = user.invoke(owner, take, &mut c) else {
        panic!("missing second fault")
    };
    assert_ne!(next, id);
    assert_eq!(user.invoke(owner, resume, &mut c).0, STALE);
    assert_eq!(
        user.invoke(owner, op(0x613, [next, 3, 0, seq]), &mut c).0,
        0
    );
    assert!(user.exited());
    assert!(user.run(l.root, 4).is_err());
}

#[test]
fn reserved_carrier_checks_revocation_and_charges_only_after_handoff() {
    use crate::carrier::{Hosted, HostedConfig};
    let (mut data, mut entry) = fixture(TARGETS[1]);
    set(&mut data, 16, 1 << 10);
    set(&mut data, 24, 1 << 10);
    entry.supported = 1 << 10;
    let boot = BootInfo::parse(&data, entry).unwrap();
    let mut s = crate::cspace::Space::new(1);
    boot.install_first(&mut s).unwrap();
    let mut rx = [0; 4096];
    let cfg = HostedConfig {
        code: [V + 0x2000000, 4096],
        ro: [V + 0x2001000, 4096],
        data: [V + 0x2002000, 4096],
        stack: [V + 0x3000000, 65536],
        tx: V + 0x3100000,
        rx: V + 0x3101000,
        entry: V + 0x2000000,
        tls: V + 0x2002000,
        invoke_va: V + 0x400,
    };
    let ram = P + 0x1000000;
    let pa = [ram, ram + 0x10000, ram + 0x20000];

    let host = Hosted::register(&mut s, &boot, &cfg, pa, &mut rx).unwrap();
    let handle = host.manager_space();
    let mut resident = host.reserve(&s, &boot, 0, 3_000_000).unwrap();
    let mut switched = false;
    let start = boot.clock_hz() / 100;
    let (_, end) = resident
        .enter_on(&s, || {
            switched = true;
            start
        })
        .unwrap();
    assert!(switched);
    assert_eq!(end, start + boot.clock_hz() * 3 / 1000);
    assert_eq!(resident.leave(&s, end), Ok(end - start));
    assert_eq!(resident.enter(&s, end).err(), Some(crate::cspace::AGAIN));
    // The failed admission fenced the thread and dropped its slot claim.
    let next = start * 2;
    let _ = resident.enter(&s, next).unwrap();
    resident.leave(&s, next + 1).unwrap();
    s.close(handle).unwrap();
    assert_eq!(
        resident
            .enter_on(&s, || panic!("revoked reservation was switched"))
            .err(),
        Some(BAD_HANDLE)
    );
    assert_eq!(
        s.install(handle, 0xffff, 2, 1, false),
        Err(crate::cspace::STALE)
    );
}

#[test]
fn worker_receipt_rejects_wrong_carrier_and_stale_or_aborted_calls() {
    use crate::carrier::user_module::{Exports, WorkerLink, WorkerReceiver};
    use crate::carrier::{Hosted, HostedConfig, Resident};
    use crate::cspace::BUSY;

    struct Service(Resident, u64);
    impl WorkerReceiver for Service {
        fn carrier(&mut self) -> &mut Resident {
            &mut self.0
        }
        fn execute(&mut self, w: &mut [u64; 32]) -> core::result::Result<u64, i64> {
            assert_ne!(w[1], 0);
            assert_ne!(w[2], 0);
            if w[0] == 14 {
                assert_eq!(w[3..6], [16, 7, 8]);
            } else {
                assert_eq!(w[0], 1);
                assert_eq!(w[3..7], [24, 7, 8, 9]);
            }
            w[12..16].copy_from_slice(&[11, 12, 13, 14]);
            Ok(self.1)
        }
    }
    for abort in [false, true] {
        let (mut data, mut entry) = fixture(TARGETS[1]);
        set(&mut data, 16, 1 << 10);
        set(&mut data, 24, 1 << 10);
        entry.supported = 1 << 10;
        let boot = BootInfo::parse(&data, entry).unwrap();
        let mut s = crate::cspace::Space::new(1);
        boot.install_first(&mut s).unwrap();
        let mut register = |i: u64| {
            let va = V + 0x2000000 + i * 0x2000000;
            let p = P + 0x1000000 + i * 0x400000;
            let cfg = HostedConfig {
                code: [va, 4096],
                ro: [va + 4096, 4096],
                data: [va + 8192, 4096],
                stack: [va + 0x1000000, 65536],
                tx: va + 0x1100000,
                rx: va + 0x1101000,
                entry: va,
                tls: va + 8192,
                invoke_va: V + 0x400,
            };
            Hosted::register(
                &mut s,
                &boot,
                &cfg,
                [p, p + 65536, p + 131072],
                &mut [0; 4096],
            )
            .unwrap()
        };
        let mut app = register(0);
        let mut foreign = register(1);
        let mut provider = register(2);
        let fake = register(3);
        let mut service2 = Service(fake.reserve(&s, &boot, 0, 3_000_000).unwrap(), 0);
        let exports = Exports::install(app.space_mut()).unwrap();
        let mut link = WorkerLink::install(provider.space_mut()).unwrap();
        link.bind_kernel(&mut app, &exports).unwrap();
        assert!(link.bind_kernel(&mut app, &exports).is_err());
        let mut service = Service(provider.reserve(&s, &boot, 0, 3_000_000).unwrap(), 0);
        let start = boot.clock_hz() / 100;
        service.0.enter(&s, start).unwrap();
        service.0.leave(&s, start + 1).unwrap();
        let args = [7, 8, 9];
        assert!(link.call_kernel(&mut app, &mut service2, 1, &args).is_err());
        assert!(
            link.call_kernel(&mut foreign, &mut service, 1, &args)
                .is_err()
        );
        assert_eq!(
            link.call_kernel(&mut app, &mut service, 1, &[]),
            Err(INVALID)
        );
        assert_eq!(
            link.call_kernel(&mut app, &mut service, 1, &args),
            Ok((0, [11, 12, 13, 14]))
        );
        if abort {
            service.1 = 5;
            assert!(link.call_kernel(&mut app, &mut service, 1, &args).is_err());
            assert_eq!(
                link.call_kernel(&mut app, &mut service, 1, &args),
                Err(BUSY)
            );
            assert_eq!(link.release_kernel(&mut app, &mut service), Err(BUSY));
            continue;
        }
        service.1 = 4;
        assert_eq!(
            link.call_kernel(&mut app, &mut service, 14, &args[..2]),
            Ok((4, [0; 4]))
        );
        service.1 = 0;
        assert!(
            link.call_kernel(&mut app, &mut service, 14, &args[..2])
                .is_ok()
        );
        assert_eq!(
            link.call_kernel(&mut app, &mut service, 1, &args),
            Err(BUSY)
        );
        link.release_kernel(&mut app, &mut service).unwrap();
    }
}

#[test]
fn scheduler_requires_the_original_cpu_object_and_current_branch_rights() {
    use crate::cspace::{REVOKED, Space};
    for target in TARGETS {
        let (data, entry) = fixture(target);
        let boot = BootInfo::parse(&data, entry).unwrap();
        let mut first = Space::new(1);
        boot.install_first(&mut first).unwrap();
        let root = FIRST_GRANT + 1;
        let mut r = Request {
            number: INVOKE,
            handle: root,
            method: 0x417,
            args: [0; 4],
        };
        let cpu = boot.resolve_scheduler(&first, r).unwrap();
        assert_eq!((cpu.index, cpu.hwid), (0, entry.hwid));
        r.handle = first.derive(root, (1 << 17) | 8, 0).unwrap();
        assert_eq!(boot.resolve_scheduler(&first, r).unwrap().index, 0);
        r.method = 0x416;
        assert_eq!(boot.resolve_scheduler(&first, r).err(), Some(DENIED));
        assert_eq!(
            boot.invoke(Context::First(&mut first), r, 0, &mut [0; 1024]),
            Reply::error(DENIED)
        );
        r.method = 0x417;
        r.args[0] = 1;
        assert_eq!(boot.resolve_scheduler(&first, r).err(), Some(INVALID));
        r.args[0] = 0;
        let revoke = first.revoke(1, r.handle).unwrap();
        assert_eq!(boot.resolve_scheduler(&first, r).err(), Some(REVOKED));
        first.finish(1, revoke).unwrap();
        assert_eq!(boot.resolve_scheduler(&first, r).err(), Some(BAD_HANDLE));
        r.handle = ADMIN;
        assert_eq!(boot.resolve_scheduler(&first, r).err(), Some(DENIED));
        r.handle = SELF;
        assert_eq!(boot.resolve_scheduler(&first, r).err(), Some(WRONG_TYPE));
        first.install(0x89, FIRST_GRANT, 4, 1 << 17, false).unwrap();
        r.handle = 0x89;
        assert_eq!(boot.resolve_scheduler(&first, r).err(), Some(DENIED));
    }
}

#[test]
fn live_first_budget_is_a_reference_and_bind_requires_an_exact_snapshot() {
    use crate::scheduling::{Context as Policy, Cpu as Scheduler, Identity, Pages, bind_record};
    use core::sync::atomic::AtomicU64;
    let (data, entry) = fixture(TARGETS[0]);
    let boot = BootInfo::parse(&data, entry).unwrap();
    let mut first = crate::cspace::Space::new(1);
    boot.install_first(&mut first).unwrap();
    assert_eq!(boot.scheduler_ram(&first, FIRST_GRANT), Ok((P + 0x1000000, 0x4000000)));
    assert_eq!(boot.scheduler_ram(&first, FIRST_GRANT + 1), Err(WRONG_TYPE));
    for h in [0x41, 0x42] {
        first.install(h, h, 2, 16 | 32 | 64 | 256, false).unwrap()
    }
    let mut n = crate::ipc::Notification::<2>::new(NOTIFY);
    let c = &mut Policy {
        space: &mut first,
        target: FIRST_GRANT + 1,
        subject: 1,
        notification: &mut n,
        allowed: 1,
        boot_root: true,
        admin: true,
    };
    let key = Identity::new(SELF, 1);
    let mut p = Scheduler::<16, 1, 2>::bootstrap(&boot, c, &key).unwrap();
    let mut tx = [0; 1024];
    assert_eq!(bind_record(&tx), Err(-18));
    tx[..8].copy_from_slice(b"GIC1\x01\0\0\0");
    set(&mut tx, 8, 0x0001_0080_0000_0410);
    set(&mut tx, 16, 0xabbc);
    for (i, v) in [
        0x41,
        0x42,
        ADDRESS,
        4096,
        8192,
        4,
        NOTIFY,
        1,
        SELF,
        boot.first_budget(),
        boot.first_period(),
        0,
    ]
    .into_iter()
    .enumerate()
    {
        set(&mut tx, 32 + i * 8, v)
    }
    let record = bind_record(&tx).unwrap();
    for i in [8, 12, 14, 24, 120, 128, 1023] {
        tx[i] ^= 1;
        assert_eq!(bind_record(&tx), Err(if i < 24 { -18 } else { INVALID }));
        tx[i] ^= 1;
    }
    let d = [const { AtomicU64::new(0) }; 512];
    let e = [const { AtomicU64::new(0) }; 512];
    let pages = || Pages {
        decision: &d,
        events: &e,
        frames: [0x41, 0x42],
        address: ADDRESS,
        va: [4096, 8192],
        granule: 4096,
    };
    let mut wrong = record;
    wrong[9] += 1;
    assert_eq!(p.bind(c, pages(), wrong, 4), Err(INVALID));
    assert_eq!(p.bind(c, pages(), record, 4), Ok((1, 4096)));
    assert_eq!(
        p.reserve_entry(c, SELF, 1, 100, 5),
        Err(crate::cspace::BUSY)
    );
    assert!(p.rescue(c, SELF, 5, 100).is_err());
    assert_eq!(
        p.budget(c, [boot.first_period(), boot.first_period(), 1, 0], 5),
        Err(crate::cspace::AGAIN)
    );
    assert_eq!(
        p.budget(
            c,
            [
                boot.first_period() - boot.first_budget(),
                boot.first_period(),
                1,
                0
            ],
            5
        ),
        Ok((1, boot.first_period() + 5))
    );
}
