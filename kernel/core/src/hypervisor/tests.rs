use super::*;
use crate::cspace::{NO_RESOURCE, Space};

const HOST: Host = Host {
    features: 0x809,
    cpu_mask: 3,
    frequency: 100_000_000,
    ipa_bits: 40,
};
const PLAN: [u64; 10] = [1, 2, 256, 3, 0, 1, 0, 0x0800_0000, 0x0203_0000, 0];
const ROOT: u64 = 32;
const ENTRY: u64 = 0x4008_0000;
const VM1: [u64; 12] = [3, 7, 0, 183, 0, ENTRY, 0, 0x4800_0000, 0, 256, 0, 0];

fn run(id: u64) -> Run {
    Run {
        caller: Caller {
            thread: id + 1,
            principal: 9,
            exec_gen: 1,
            direct: false,
        },
        id,
        generation: 1,
    }
}
fn binding(id: u64) -> Binding {
    Binding {
        owner: run(id).caller,
        notify_oid: 80 + id,
        mask: 1,
        branch: 2,
    }
}
fn configured() -> Vm {
    let mut vm = Vm::new(ROOT, 1).unwrap();
    assert_eq!(vm.setup(HOST, PLAN), Ok((ROOT, 1)));
    for id in 0..2 {
        let mut cfg = VM1;
        cfg[2] = id;
        assert_eq!(vm.configure(50 + id, cfg), Ok(1));
        assert_eq!(vm.bind(id, 1, binding(id)), Ok(1));
    }
    assert_eq!(vm.gate(ROOT, 1, 1, 0), Ok((State::Paused, 2)));
    assert_eq!(vm.gate(ROOT, 2, 2, 100), Ok((State::Running, 3)));
    vm
}
fn enter(vm: &mut Vm) {
    vm.begin_run(run(0), 0, vm.info()[3]).unwrap();
    assert_eq!(vm.recheck(run(0)), Ok(None));
}

#[test]
fn vm1_feature_and_layout_checks() {
    let mut vm = Vm::new(ROOT, 1).unwrap();
    assert_eq!(
        vm.info(),
        [ROOT, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    for features in [1, 9, 0x808, 0x801] {
        assert_eq!(vm.setup(Host { features, ..HOST }, PLAN), Err(UNSUPPORTED));
    }
    let mut p = PLAN;
    p[8] = u64::MAX - 4095;
    assert_eq!(vm.setup(HOST, p), Err(RANGE));
    p = PLAN;
    p[9] = 1;
    assert_eq!(vm.setup(HOST, p), Err(INVALID));
    assert_eq!(vm.setup(HOST, PLAN), Ok((ROOT, 1)));
    assert_eq!(vm.gate(ROOT, 1, 1, 0), Err(BUSY));
    assert_eq!(vm.configure(50, VM1), Ok(1));
    assert_eq!(vm.configure(51, VM1), Err(BUSY));
    assert_eq!(vm.bind(0, 1, binding(0)), Ok(1));
    assert_eq!(vm.bind(1, 1, binding(0)), Err(BUSY));
    assert_eq!(
        vm.info(),
        [
            ROOT,
            1,
            1,
            1,
            1,
            1,
            2,
            256,
            3,
            HOST.frequency,
            1,
            0,
            1,
            1,
            0,
            0
        ]
    );
    assert_eq!(core::mem::size_of::<IrqOp>(), 24);
}

#[test]
fn closing_gate_covers_published_intent_and_uses_cspace_tickets() {
    let mut vm = configured();
    let mut space = Space::<1>::new(1);
    vm.begin_run(run(0), 0, 1).unwrap();
    let mut ticket = vm
        .submit(
            &mut space,
            4,
            Drain::Gate {
                vm: ROOT,
                seq: 3,
                action: 3,
            },
        )
        .unwrap();
    assert_eq!(vm.info()[1..3], [4, 4]);
    assert_eq!(vm.info()[14], 1);
    assert_eq!(ticket.acknowledge(&mut vm, &mut space), Err(AGAIN));
    assert_eq!(space.progress(4, ticket.id()), Err(AGAIN));
    assert_eq!(vm.recheck(run(0)), Err(BUSY));
    assert_eq!(ticket.acknowledge(&mut vm, &mut space), Ok(()));
    assert_eq!(space.progress(4, ticket.id()), Ok(()));
    assert_eq!(ticket.finish(&mut space, 3, ticket.id()), Err(STALE));
    assert!(matches!(
        vm.submit(
            &mut space,
            4,
            Drain::Gate {
                vm: ROOT,
                seq: 5,
                action: 4
            }
        ),
        Err(NO_RESOURCE)
    ));
    assert_eq!(vm.info()[1..3], [2, 5]);
    assert_eq!(ticket.finish(&mut space, 4, ticket.id()), Ok((2, 5)));
    assert_eq!(ticket.finish(&mut space, 4, ticket.id()), Err(STALE));
    let mut retire = vm
        .submit(
            &mut space,
            4,
            Drain::Gate {
                vm: ROOT,
                seq: 5,
                action: 4,
            },
        )
        .unwrap();
    retire.acknowledge(&mut vm, &mut space).unwrap();
    assert_eq!(retire.finish(&mut space, 4, retire.id()), Ok((6, 7)));
    assert_eq!(vm.info()[12..], [0; 4]);
    assert_eq!(vm.begin_run(run(0), 0, 1), Err(BUSY));
}

#[test]
fn only_original_runner_can_consume_an_exit_once() {
    let mut vm = configured();
    enter(&mut vm);
    vm.guest_regs(run(0)).unwrap()[0] = 0x1234_0000_c400_0003;
    let e = vm.leave(run(0), ENTRY, 0x5a00_0000, Trap::Hvc, 7).unwrap();
    assert_eq!(
        e.words,
        [
            1,
            1,
            0,
            4,
            ENTRY,
            ENTRY + 4,
            0,
            0,
            0,
            0,
            0x5a00_0000,
            0xc400_0003,
            1,
            7,
            1,
            0
        ]
    );
    assert_eq!(vm.begin_run(run(0), 0, 1), Err(BUSY));
    let mut other = run(0);
    other.caller.direct = true;
    assert_eq!(vm.read_exit(other, 1), Err(DENIED));
    other.caller = run(1).caller;
    assert_eq!(vm.complete(other, 1, 2, 10, 1), Err(DENIED));
    vm.publish_version(2).unwrap();
    assert_eq!(vm.complete(run(0), 1, 2, 10, 1), Err(STALE));
    assert_eq!(vm.read_exit(run(0), 1), Ok(e));
    assert_eq!(vm.complete(run(0), 1, 0, 0, 2), Err(INVALID));
    assert_eq!(vm.complete(run(0), 1, 2, 10, 2), Ok(()));
    assert_eq!(vm.complete(run(0), 1, 2, 11, 2), Err(STALE));
    enter(&mut vm);
    assert_eq!(vm.guest_regs(run(0)).unwrap()[0], 10);
    vm.cancel_run(run(0)).unwrap();
    assert_eq!(vm.info()[14..], [0, 0]);
}

#[test]
fn reset_invalidates_old_owners_and_keeps_peer_running() {
    let mut vm = configured();
    let mut space = Space::<4>::new(1);
    enter(&mut vm);
    let mut ticket = vm
        .submit(
            &mut space,
            4,
            Drain::Reset {
                id: 0,
                generation: 1,
            },
        )
        .unwrap();
    assert_eq!(ticket.acknowledge(&mut vm, &mut space), Err(AGAIN));
    assert_eq!(vm.leave(run(0), ENTRY, 0, Trap::Kick, 10), Err(BUSY));
    ticket.acknowledge(&mut vm, &mut space).unwrap();
    assert_eq!(ticket.finish(&mut space, 4, ticket.id()), Ok((2, 0)));
    assert_eq!(vm.configure(55, VM1), Err(BUSY));
    assert_eq!(vm.configure(50, VM1), Ok(2));
    assert_eq!(vm.bind(0, 2, binding(0)), Ok(1));
    assert_eq!(vm.begin_run(run(0), 0, 1), Err(STALE));
    assert_eq!(vm.timers(0, 1, true, false), Err(STALE));
    assert_eq!(vm.begin_run(run(1), 0, 1), Ok(()));
}

#[test]
fn wake_before_and_after_registration_and_pause() {
    let mut vm = configured();
    enter(&mut vm);
    vm.leave(run(0), ENTRY, 0, Trap::Wait { event: false }, 20)
        .unwrap();
    assert_eq!(vm.wake(run(0), 1, 0, 0), Ok((1, 0)));
    vm.timers(0, 1, true, false).unwrap();
    assert_eq!(vm.wake(run(0), 1, 1, 1), Ok((2, 2)));
    vm.timers(0, 1, false, false).unwrap();
    assert_eq!(vm.wake(run(0), 1, 2, 1), Ok((2, 0)));
    vm.timers(0, 1, false, true).unwrap();
    assert_eq!(vm.take_notice(0), Some(binding(0)));
    assert_eq!(vm.take_notice(0), None);
    vm.gate(ROOT, 3, 3, 0).unwrap();
    vm.finish_gate(4).unwrap();
    assert_eq!(vm.wake(run(0), 1, 0, 0), Ok((4, 6)));
    vm.complete(run(0), 1, 0, 0, 1).unwrap();
    vm.gate(ROOT, 5, 2, 9000).unwrap();
    assert_eq!(vm.epoch, Some(100));
    vm.kick(0, 1).unwrap();
    vm.begin_run(run(0), 0, 1).unwrap();
    let e = vm.recheck(run(0)).unwrap().unwrap();
    assert_eq!((e.words[3], e.words[4], e.words[13]), (6, ENTRY + 4, 0));
}

fn spi(field: u32, op: u32, value: u64) -> IrqOp {
    IrqOp {
        target: u32::MAX,
        intid: 48,
        field,
        op,
        value,
    }
}
#[test]
fn irq_batches_are_atomic_and_route_changes_preserve_active_owner() {
    let mut vm = configured();
    assert_eq!(
        vm.irq(ROOT, 1, &mut [spi(5, 1, 1), spi(4, 1, 2)]),
        Err(RANGE)
    );
    let mut read = [spi(5, 0, 0), spi(8, 0, 0), spi(7, 0, 0)];
    assert_eq!(vm.irq(ROOT, 1, &mut read), Ok((1, 3)));
    assert_eq!(read.map(|q| q.value), [0, 0, 0]);
    vm.irq(ROOT, 1, &mut [spi(5, 1, 1), spi(6, 2, 1), spi(10, 2, 1)])
        .unwrap();
    assert_eq!(vm.irq(ROOT, 1, &mut [spi(4, 1, 1)]), Err(STALE));
    vm.irq(ROOT, 2, &mut [spi(6, 3, 1), spi(4, 1, 1)]).unwrap();
    vm.irq(ROOT, 3, &mut read).unwrap();
    assert_eq!(read.map(|q| q.value), [1, 1, 1]);
    vm.irq(ROOT, 0, &mut [spi(5, 1, 0), spi(6, 2, 1), spi(10, 3, 1)])
        .unwrap();
    vm.irq(ROOT, 0, &mut [spi(10, 2, 1)]).unwrap();
    read.iter_mut().for_each(|q| q.value = 0);
    vm.irq(ROOT, 0, &mut read).unwrap();
    assert_eq!(read.map(|q| q.value), [0, 1, 2]);
}

struct Page(Leaf, [u8; 4096]);
impl PinnedRam for Page {
    fn leaf(&self) -> Leaf {
        self.0
    }
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<(), i64> {
        out.copy_from_slice(&self.1[offset as usize..][..out.len()]);
        Ok(())
    }
    fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), i64> {
        self.1[offset as usize..][..data.len()].copy_from_slice(data);
        Ok(())
    }
}
#[test]
fn stale_or_cross_leaf_copies_never_change_backing() {
    let mut vm = configured();
    let mut page = Page(
        Leaf {
            vm: ROOT,
            map_id: 7,
            base: ENTRY,
            bytes: 4096,
            rights: 0xe0,
            ordinary: true,
            private: true,
            invalidating: false,
        },
        [0; 4096],
    );
    let tail = ENTRY + 4088;
    assert_eq!(vm.copy(ROOT, 7, tail, true, &mut [7; 8], &mut page), Ok(8));
    assert_eq!(
        vm.copy(ROOT, 7, tail, true, &mut [8; 9], &mut page),
        Err(RANGE)
    );
    page.0.map_id = 8;
    assert_eq!(
        vm.copy(ROOT, 7, tail, true, &mut [8; 8], &mut page),
        Err(STALE)
    );
    let mut read = [0; 8];
    assert_eq!(vm.copy(ROOT, 8, tail, false, &mut read, &mut page), Ok(8));
    assert_eq!(read, [7; 8]);
    page.0.private = false;
    assert_eq!(vm.check_leaf(page.0), Err(DENIED));
    page.0.rights = 0x60;
    page.0.base = PLAN[7];
    assert_eq!(vm.check_leaf(page.0), Err(DENIED));
}

#[test]
fn register_batches_preserve_aliases_reservations_and_exit_destinations() {
    let mut vm = configured();
    let mut ds = [[0; 4]; 31];
    let (n, total) = list_regs(0, &mut ds).unwrap();
    assert_eq!(n, 31);
    assert_eq!(ds[30], [reg_id(1, 30), 8, 7, u64::MAX]);
    assert_eq!(list_regs(total, &mut ds), Ok((0, total)));
    assert_eq!(list_regs(total + 1, &mut ds), Err(RANGE));
    let mut reads = [
        [reg_id(1, 0), 0, 0],
        [reg_id(2, 2), 0, 0],
        [reg_id(4, 18), 0, 0],
    ];
    vm.registers(run(0), false, &mut reads, 100).unwrap();
    assert_eq!(reads.map(|v| v[1]), [VM1[7], 0x3c5, HOST.frequency]);
    let mut alias = [[reg_id(2, 4), 55, 0], [reg_id(4, 23), 66, 0]];
    assert_eq!(vm.registers(run(0), true, &mut alias, 100), Err(INVALID));
    let mut tls = [[reg_id(4, 23), 0, 0]];
    vm.registers(run(0), false, &mut tls, 100).unwrap();
    assert_eq!(tls[0][1], 0);
    alias[1][1] = 55;
    vm.registers(run(0), true, &mut alias, 100).unwrap();
    let mut ctls = [
        [reg_id(4, 19), 1, 0],
        [reg_id(4, 20), 300, 0],
        [reg_id(4, 21), 1, 0],
        [reg_id(4, 22), 300, 0],
    ];
    vm.registers(run(0), true, &mut ctls, 100).unwrap();
    let mut timers = [[reg_id(4, 19), 0, 0], [reg_id(4, 21), 0, 0]];
    vm.registers(run(0), false, &mut timers, 350).unwrap();
    assert_eq!(timers.map(|v| v[1]), [1, 5]);
    enter(&mut vm);
    vm.leave(run(0), ENTRY, 0, Trap::Hvc, 10).unwrap();
    let mut denied = [[reg_id(1, 1), 42, 0], [reg_id(1, 0), 11, 0]];
    assert_eq!(vm.registers(run(0), true, &mut denied, 0), Err(DENIED));
    let mut x1 = [[reg_id(1, 1), 0, 0]];
    vm.registers(run(0), false, &mut x1, 0).unwrap();
    assert_eq!(x1[0][1], 0);
    assert_eq!(
        vm.registers(run(0), true, &mut [[reg_id(2, 0), ENTRY + 4, 0]], 0),
        Err(DENIED)
    );
    vm.registers(run(0), true, &mut denied[..1], 0).unwrap();
    vm.complete(run(0), 1, 2, 99, 1).unwrap();
    enter(&mut vm);
    assert_eq!(vm.guest_regs(run(0)).unwrap()[..2], [99, 42]);
}

#[test]
fn mmio_width_sign_extension_and_ambiguous_pc() {
    let mut vm = configured();
    enter(&mut vm);
    let load = Trap::Load {
        gpa: PLAN[7],
        width: 1,
        reg: 12,
        signed: true,
        word: true,
    };
    assert_eq!(vm.leave(run(0), ENTRY, 0, load, 1).unwrap().words[3], 2);
    assert_eq!(
        vm.registers(run(0), true, &mut [[reg_id(1, 12), 8, 0]], 0),
        Err(DENIED)
    );
    vm.complete(run(0), 1, 1, 0x80, 1).unwrap();
    enter(&mut vm);
    assert_eq!(vm.guest_regs(run(0)).unwrap()[12], 0xffff_ff80);
    let exit = vm.leave(run(0), u64::MAX - 3, 0, load, 1).unwrap();
    assert_eq!(exit.words[3], 9);
    assert_eq!(exit.words[14], 0);
    assert_eq!(vm.complete(run(0), 2, 1, 8, 1), Err(INVALID));
    vm.complete(run(0), 2, 3, 0, 1).unwrap();
    assert_eq!(vm.begin_run(run(0), 0, 1), Err(BUSY));
}

#[test]
fn timer_and_injection_keep_private_sources_and_generation_scope() {
    let mut vm = configured();
    assert_eq!(vm.inject(0, 1, 27, 2, 0), Err(DENIED));
    assert_eq!(vm.inject(0, 1, 31, 1, 0), Err(DENIED));
    assert_eq!(vm.inject(1, 1, 48, 2, 0), Err(DENIED));
    assert_eq!(vm.inject(0, 1, 48, 2, 0), Ok(1));
    assert_eq!(vm.inject(0, 1, 48, 3, 0), Ok(2));
    vm.timer(0, 1, 100, 31, 7).unwrap();
    assert_eq!(vm.tick(0, 1, 99), Ok(100));
    assert_eq!(vm.tick(0, 1, 120), Ok(121));
    assert_eq!(vm.cpu_info(0).unwrap().2[7], 1);
    assert_eq!(vm.cpu_info(1).unwrap().2[7], 0);
    vm.reset(0, 1).unwrap();
    vm.finish_reset(0, 1).unwrap();
    assert_eq!(vm.tick(0, 1, 121), Err(STALE));
    assert_eq!(vm.cpu_info(0).unwrap().2[7], 0);
}

#[test]
fn dispatch_checks_capabilities_first_and_preserves_control_cookie() {
    use crate::invoke::{INVOKE, Request, WRONG_TYPE};
    let mut vm = Vm::new(ROOT, 1).unwrap();
    let mut space = Space::<16>::new(1);
    space.install(1, ROOT, 3, 1, true).unwrap();
    space.install(2, ROOT, 3, 1 | 16 | 1 << 15, true).unwrap();
    space.install(3, 7, 4, 1 << 19, true).unwrap();
    let mut rx = [0xcc; 1024];
    let mut tx = [0; 1024];
    let ctx = |host| Context {
        caller: run(0).caller,
        host,
        authority_oid: 7,
        counter: 10,
        guest_root: ROOT,
        binding: None,
        permit: None,
        ram: None,
    };
    let request = |handle, method, args| Request {
        number: INVOKE,
        handle,
        method,
        args,
    };
    let absent = Host {
        features: 0,
        ..HOST
    };
    assert!(matches!(
        vm.invoke(
            &mut space,
            request(3, 0x320, [3, 0, 0, 0]),
            ctx(HOST),
            &tx,
            &mut rx
        ),
        Err(WRONG_TYPE)
    ));
    assert!(matches!(
        vm.invoke(
            &mut space,
            request(1, 0x320, [3, 0, 0, 0]),
            ctx(absent),
            &tx,
            &mut rx
        ),
        Err(DENIED)
    ));
    assert!(matches!(
        vm.invoke(
            &mut space,
            request(2, 0x320, [3, 0, 0, 0]),
            ctx(absent),
            &tx,
            &mut rx
        ),
        Err(UNSUPPORTED)
    ));
    assert_eq!(rx, [0xcc; 1024]);
    tx[..8].copy_from_slice(b"GIC1\x01\0\0\0");
    tx[8..12].copy_from_slice(&0x320u32.to_le_bytes());
    tx[12] = 112;
    tx[14] = 1;
    for (dst, x) in tx[32..].as_chunks_mut::<8>().0.iter_mut().zip(PLAN) {
        dst.copy_from_slice(&x.to_le_bytes());
    }
    assert!(matches!(
        vm.invoke(
            &mut space,
            request(2, 0x320, [3, 0, 0, 0]),
            ctx(HOST),
            &tx,
            &mut rx
        ),
        Ok(Outcome::Done(ROOT, 1))
    ));
    assert!(matches!(
        vm.invoke(
            &mut space,
            request(1, 0x321, [0; 4]),
            ctx(HOST),
            &tx,
            &mut rx
        ),
        Ok(Outcome::Done(1, 1))
    ));
    assert_eq!(&rx[12..16], &[160, 0, 1, 0]);
    tx[8..12].copy_from_slice(&0x325u32.to_le_bytes());
    tx[12..14].copy_from_slice(&800u16.to_le_bytes());
    tx[14] = 32;
    tx[16] = 99;
    tx[32..].fill(0);
    for (i, q) in tx[32..800].as_chunks_mut::<24>().0.iter_mut().enumerate() {
        q[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        q[4] = 32 + i as u8;
        q[8] = 9;
    }
    assert!(matches!(
        vm.invoke(
            &mut space,
            request(2, 0x325, [ROOT, 1, 32, 0]),
            ctx(HOST),
            &tx,
            &mut rx
        ),
        Ok(Outcome::Done(1, 32))
    ));
    assert_eq!(rx[16], 99);
    assert!(rx[32..800].as_chunks::<24>().0.iter().all(|q| q[16] == 1));
    tx[801] = 1;
    assert!(matches!(
        vm.invoke(
            &mut space,
            request(2, 0x325, [ROOT, 1, 32, 0]),
            ctx(HOST),
            &tx,
            &mut rx
        ),
        Err(INVALID)
    ));
}

#[test]
fn lost_runner_is_recalled_and_exit_cannot_be_claimed() {
    let mut vm = configured();
    enter(&mut vm);
    vm.leave(
        run(0),
        ENTRY,
        0,
        Trap::Store {
            gpa: PLAN[7],
            width: 4,
            value: 5,
        },
        1,
    )
    .unwrap();
    vm.begin_run(run(1), 1, 1).unwrap();
    assert_eq!(vm.revoke_runner(2), 2);
    assert_eq!(vm.info()[13..], [0, 2, 1]);
    assert_eq!(vm.read_exit(run(0), 1), Err(crate::cspace::REVOKED));
    assert_eq!(vm.complete(run(0), 1, 2, 0, 1), Err(crate::cspace::REVOKED));
    assert_eq!(vm.recheck(run(1)), Err(BUSY));
    assert_eq!(vm.info()[14], 0);
    vm.reset(0, 1).unwrap();
    vm.finish_reset(0, 1).unwrap();
    assert_eq!(vm.info()[15], 0);
}

#[test]
fn cross_page_io_retains_original_map_id_for_every_chunk() {
    let mut vm = configured();
    let mut first = Page(
        Leaf {
            vm: ROOT,
            map_id: 1,
            base: 0x4600_0000,
            bytes: 4096,
            rights: 0xe0,
            ordinary: true,
            private: true,
            invalidating: false,
        },
        [0; 4096],
    );
    let mut second = Page(
        Leaf {
            map_id: 2,
            base: 0x4600_1000,
            ..first.0
        },
        [0; 4096],
    );
    let mut data = [0u8; 4096];
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i % 251) as u8
    }
    let mut done = 0;
    for n in [256, 992, 992, 992, 864] {
        let page = if done == 0 { &mut first } else { &mut second };
        let gpa = 0x4600_0f00 + done as u64;
        assert_eq!(
            vm.copy(
                ROOT,
                page.0.map_id,
                gpa,
                true,
                &mut data[done..done + n],
                page
            ),
            Ok(n as u64)
        );
        done += n;
    }
    assert_eq!(done, 4096);
    assert_eq!(&first.1[3840..], &data[..256]);
    assert_eq!(&second.1[..3840], &data[256..]);
    second.0.invalidating = true;
    assert_eq!(
        vm.copy(ROOT, 2, second.0.base, true, &mut [1; 992], &mut second),
        Err(BUSY)
    );
    second.0.map_id = 3;
    second.0.invalidating = false;
    second.1.fill(0);
    assert_eq!(
        vm.copy(ROOT, 2, second.0.base, true, &mut [1; 992], &mut second),
        Err(STALE)
    );
    assert_eq!(second.1, [0; 4096]);
}

#[test]
fn abi_one_control_records_drive_a_runner_and_ticket() {
    use crate::invoke::{INVOKE, Request};
    let mut vm = Vm::new(ROOT, 1).unwrap();
    let mut space = Space::<16>::new(1);
    let authority = 7;
    let manager = 1 | 16 | 1 << 15;
    let owner = run(0).caller;
    space.install(1, ROOT, 3, manager, true).unwrap();
    space.install(2, authority, 4, 1 << 19, true).unwrap();
    space
        .install(3, 50, 9, manager | 32 | 64 | 1 << 14, true)
        .unwrap();
    space
        .install(4, owner.thread, 5, 1 | 1 << 15, true)
        .unwrap();
    space.install(5, 80, 7, 1 << 12, true).unwrap();
    let mut reservation = binding(0);
    reservation.branch = space.lookup(4).unwrap().branch;
    let invoke = |vm: &mut Vm,
                  space: &mut Space<16>,
                  op: u32,
                  args: [u64; 4],
                  body: &[u64],
                  rx: &mut [u8; 1024]| {
        let mut tx = [0; 1024];
        if !body.is_empty() {
            tx[..8].copy_from_slice(b"GIC1\x01\0\0\0");
            tx[8..12].copy_from_slice(&op.to_le_bytes());
            tx[12..14].copy_from_slice(&((32 + body.len() * 8) as u16).to_le_bytes());
            tx[14] = 1;
            for (dst, x) in tx[32..].as_chunks_mut::<8>().0.iter_mut().zip(body) {
                dst.copy_from_slice(&x.to_le_bytes())
            }
        }
        let req = Request {
            number: INVOKE,
            method: op as u64,
            handle: if op < 0x900 { 1 } else { 3 },
            args,
        };
        let ctx = Context {
            caller: owner,
            host: HOST,
            authority_oid: authority,
            counter: 100,
            guest_root: ROOT,
            binding: Some(reservation),
            permit: Some(Permit {
                runner: Run {
                    caller: owner,
                    id: 0,
                    generation: 1,
                },
                decision: 1,
                budget: 1000,
                host_cpu: 0,
                map_version: 1,
            }),
            ram: None,
        };
        vm.invoke(space, req, ctx, &tx, rx)
    };
    let mut rx = [0; 1024];
    let mut plan = PLAN;
    plan[1] = 1;
    let mut cfg = VM1;
    cfg[0] = 1;
    cfg[1] = 2;
    for (op, args, body) in [
        (0x320, [2, 0, 0, 0], plan.as_slice()),
        (0x901, [0; 4], cfg.as_slice()),
        (0x90c, [1, 4, 5, 1], &[]),
        (0x322, [ROOT, 1, 1, 0], &[]),
        (0x322, [ROOT, 2, 2, 0], &[]),
    ] {
        assert!(matches!(
            invoke(&mut vm, &mut space, op, args, body, &mut rx),
            Ok(Outcome::Done(..))
        ));
    }
    let Outcome::Enter(intent, 1000) =
        invoke(&mut vm, &mut space, 0x905, [1, 0, 1000, 0], &[], &mut rx).unwrap()
    else {
        panic!("unaccepted Run")
    };
    assert_eq!(vm.recheck(intent), Ok(None));
    let exit = vm
        .leave(intent, ENTRY, 0, Trap::Wait { event: false }, 100)
        .unwrap();
    assert!(matches!(exit.publish(&mut rx), Outcome::Done(1, 5)));
    assert_eq!(&rx[12..16], &[160, 0, 1, 0]);
    let original = rx;
    assert!(matches!(
        invoke(&mut vm, &mut space, 0x905, [1, 1, 0, 0], &[], &mut rx),
        Ok(Outcome::Done(1, 5))
    ));
    assert_eq!(rx, original);
    assert!(matches!(
        invoke(&mut vm, &mut space, 0x90d, [1, 1, 1, 1], &[], &mut rx),
        Ok(Outcome::Done(1, 0))
    ));
    let Outcome::Pending(mut ticket) =
        invoke(&mut vm, &mut space, 0x322, [ROOT, 3, 3, 0], &[], &mut rx).unwrap()
    else {
        panic!("pause lost ticket")
    };
    assert_eq!(vm.take_notice(0), Some(reservation));
    ticket.acknowledge(&mut vm, &mut space).unwrap();
    assert_eq!(
        ticket.finish(&mut space, owner.principal, ticket.id()),
        Ok((2, 5))
    );
    assert!(matches!(
        invoke(&mut vm, &mut space, 0x906, [1, 0, 0, 1], &[], &mut rx),
        Ok(Outcome::Done(0, 0))
    ));
    assert!(matches!(
        invoke(&mut vm, &mut space, 0x906, [1, 0, 0, 1], &[], &mut rx),
        Err(STALE)
    ));
}

#[test]
fn stage2_loan_rejects_same_gpa_replacement_and_stale_release() {
    let vm = configured();
    let addr = 0x46000f00;
    let leaf = |gpa: u64| Leaf {
        vm: ROOT,
        map_id: 1 + (gpa >> 12),
        base: gpa & !4095,
        bytes: 4096,
        rights: 96,
        private: true,
        ordinary: true,
        invalidating: false,
    };
    let mut loan = Loan::<2>::empty();
    loan.acquire(&vm, 1, 7).unwrap();
    assert_eq!(
        loan.append(&vm, addr, 4096, true, |gpa| if gpa == addr {
            Ok(leaf(gpa))
        } else {
            Err(AGAIN)
        }),
        Err(AGAIN)
    );
    assert!(!loan.references(ROOT, leaf(addr).map_id));
    loan.append(&vm, addr, 4096, true, |gpa| Ok(leaf(gpa)))
        .unwrap();
    let mut gpa = addr;
    for n in [256, 992, 992, 992, 864] {
        loan.check(leaf(gpa), gpa, n, true).unwrap();
        gpa += n;
    }
    assert_eq!(gpa, addr + 4096);
    assert_eq!(loan.check(leaf(addr), addr, 257, true), Err(DENIED));
    assert_eq!(loan.check(leaf(addr), addr, 256, false), Err(DENIED));
    let old = leaf(addr + 256);
    assert_eq!(
        loan.check(Leaf { map_id: 5, ..old }, addr + 256, 992, true),
        Err(STALE)
    );
    assert!(loan.revoke(ROOT, old.map_id));
    assert_eq!(loan.check(old, addr + 256, 992, true), Err(STALE));
    assert_eq!(loan.check(leaf(addr), addr, 256, true), Err(STALE));
    loan.release(ROOT, 1, 7).unwrap();
    loan.acquire(&vm, 1, 8).unwrap();
    assert_eq!(loan.release(ROOT, 1, 7), Err(STALE));
    assert_eq!(loan.current(ROOT, 1, 8), Ok(()));
}

mod link_tests;
