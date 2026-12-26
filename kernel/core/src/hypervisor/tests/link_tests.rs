use super::*;
use crate::ipc::Notification;
const BELL: [u64; 10] = [1, 17, 2, 1, 0xa00_0050, 4, 0, 0, 0, 0];
const LINE: [u64; 10] = [2, 17, 3, 0, 0, 0, 0, 48, 0, 0];
const FAST: Host = Host {
    features: 0x1809,
    ..HOST
};
fn prepare() -> (Vm, Space<16>, Binding, Binding) {
    let mut vm = Vm::new(ROOT, 1).unwrap();
    let mut s = Space::new(1);
    s.install(1, ROOT, 3, 0x8011, true).unwrap();
    s.install(2, 80, 7, 0x3000, false).unwrap();
    s.install(3, 1, 5, 0x8001, false).unwrap();
    let bell = Binding {
        branch: s.lookup(2).unwrap().branch,
        ..binding(0)
    };
    let line = Binding {
        branch: s.lookup(3).unwrap().branch,
        ..binding(0)
    };
    let mut p = PLAN;
    p[5] = 3;
    p[6] = 2;
    assert_eq!(vm.setup(HOST, p), Err(UNSUPPORTED));
    vm.setup(FAST, p).unwrap();
    assert_eq!(vm.info()[11], 2);
    for id in 0..2 {
        let mut cfg = VM1;
        cfg[2] = id;
        vm.configure(50 + id, cfg).unwrap();
        vm.bind(id, 1, binding(id)).unwrap();
    }
    (vm, s, bell, line)
}
#[test]
fn bell_exact_once_keeps_deadline_and_rechecks_revocation() {
    let (mut vm, mut s, bell, line) = prepare();
    let mut notify = Notification::<1>::new(80);
    for (idx, value) in [
        (1, 0),
        (4, 0xa00_0051),
        (4, 0x4000_0000),
        (5, 3),
        (6, 1 << 32),
        (7, 1),
        (8, 1),
        (9, 1),
    ] {
        let mut bad = BELL;
        bad[idx] = value;
        assert!(vm.link(&mut s, 1, ROOT, bad, bell).is_err());
    }
    let id = vm.link(&mut s, 1, ROOT, BELL, bell).unwrap();
    assert_eq!(vm.link(&mut s, 1, ROOT, BELL, bell), Err(BUSY));
    vm.link(&mut s, 1, ROOT, LINE, line).unwrap();
    vm.gate(ROOT, 1, 1, 0).unwrap();
    vm.gate(ROOT, 2, 2, 100).unwrap();
    assert_eq!(vm.link(&mut s, 1, ROOT, BELL, bell), Err(BUSY));
    enter(&mut vm);
    let store = |width, value| Trap::Store {
        gpa: BELL[4],
        width,
        value,
    };
    for t in [store(8, 0), store(4, 1), store(4, 1 << 32), Trap::Hvc] {
        assert_eq!(vm.doorbell(&s, &mut notify, run(0), ENTRY, t), Ok(false));
    }
    assert_eq!(notify.peek(&s, 2).unwrap().1, 0);
    assert_eq!(
        vm.doorbell(&s, &mut notify, run(0), u64::MAX - 3, store(4, 0)),
        Err(RANGE)
    );
    assert_eq!(notify.peek(&s, 2).unwrap().1, 0);
    assert_eq!(
        vm.doorbell(&s, &mut notify, run(0), ENTRY, store(4, 0)),
        Ok(true)
    );
    assert_eq!(vm.guest_pc(run(0)), Ok(ENTRY + 4));
    assert_eq!(notify.peek(&s, 2).unwrap().2, 2);
    let exit = vm.leave(run(0), ENTRY + 4, 0, Trap::Budget, 100).unwrap();
    assert_eq!(exit.words[0], 1);
    vm.complete(run(0), 1, 0, 0, 1).unwrap();
    enter(&mut vm);
    s.close(2).unwrap();
    assert_eq!(
        vm.doorbell(&s, &mut notify, run(0), ENTRY + 4, store(4, 0)),
        Err(crate::cspace::REVOKED)
    );
    assert_eq!(vm.guest_pc(run(0)), Ok(ENTRY + 4));
    let mut t = vm
        .submit(&mut s, 9, Drain::Unlink { vm: ROOT, id })
        .unwrap();
    assert_eq!(
        vm.doorbell(&s, &mut notify, run(0), ENTRY + 4, store(4, 0)),
        Ok(false)
    );
    t.acknowledge(&mut vm, &mut s).unwrap();
    assert_eq!(t.finish(&mut s, 9, t.id()), Ok((0, 0)));
}
#[test]
fn exclusive_spi_rejects_proxies_preserves_latch_and_waits_for_active() {
    let (mut vm, mut s, _, grant) = prepare();
    let id = vm.link(&mut s, 1, ROOT, LINE, grant).unwrap();
    let owner = grant.owner;
    let args = [ROOT, id, 17, 1];
    for wrong in [
        Caller {
            direct: true,
            ..owner
        },
        Caller {
            exec_gen: 2,
            ..owner
        },
        Caller {
            principal: 11,
            ..owner
        },
        Caller { thread: 2, ..owner },
    ] {
        assert_eq!(vm.line(&s, wrong, args), Err(DENIED));
    }
    assert_eq!(vm.line(&s, owner, [ROOT, id, 18, 1]), Err(STALE));
    assert_eq!(vm.irq(ROOT, 0, &mut [spi(5, 1, 1)]), Err(DENIED));
    assert_eq!(vm.inject(0, 1, 48, 2, 0), Err(DENIED));
    assert_eq!(vm.line(&s, owner, args), Ok(2));
    assert_eq!(vm.line(&s, owner, args), Ok(2));
    let request = Drain::Unlink { vm: ROOT, id };
    assert_eq!(vm.submit(&mut s, 9, request).err(), Some(BUSY));
    vm.irq(ROOT, 0, &mut [spi(6, 2, 1), spi(10, 2, 1)]).unwrap();
    vm.line(&s, owner, [ROOT, id, 17, 0]).unwrap();
    let mut t = vm.submit(&mut s, 9, request).unwrap();
    assert_eq!(vm.line(&s, owner, args), Err(STALE));
    assert_eq!(t.acknowledge(&mut vm, &mut s), Err(AGAIN));
    assert_eq!(t.finish(&mut s, 9, t.id()), Err(AGAIN));
    let mut query = [spi(5, 0, 0), spi(8, 0, 0)];
    vm.irq(ROOT, 0, &mut query).unwrap();
    assert_eq!(query.map(|op| op.value), [0, 1]);
    vm.deactivate(0, 48).unwrap();
    t.acknowledge(&mut vm, &mut s).unwrap();
    t.finish(&mut s, 9, t.id()).unwrap();
    let next = vm.link(&mut s, 1, ROOT, LINE, grant).unwrap();
    assert!(next > id);
    assert_eq!(vm.line(&s, owner, args), Err(STALE));
    s.close(3).unwrap();
    assert_eq!(
        vm.line(&s, owner, [ROOT, next, 17, 1]),
        Err(crate::cspace::REVOKED)
    );
}
