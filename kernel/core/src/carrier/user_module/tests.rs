use super::*;

const GRANT: u64 = crate::invoke::FIRST_GRANT;
struct Fixture;
impl Image for Fixture {
    fn executable(&self, _: u64) -> bool {
        false
    }
}
fn boot() -> super::super::Layout<'static> {
    super::super::Layout {
        image: &Fixture,
        order: 4,
        page_shift: 12,
        machine: 183,
        window_bytes: PAGE,
        features: 0,
        nonce: 7,
        cpu_count: 1,
        clock_hz: 1000000,
        va_bits: 48,
        pa_bits: 48,
        image_va: 0,
        page: PAGE,
    }
}
fn layout() -> Layout {
    Layout {
        root: 0x50000000,
        base: 0x10000000,
        physical: [0x60000000, 0x60200000, 0x60400000],
        code: 0x4000,
        ro: 0x4000,
        data: 0x8000,
        entry: 0x10000110,
    }
}
fn space() -> Space<256> {
    let mut s = Space::new(1);
    s.install(ADMIN, SPACE, 4, CTL | BIND, true).unwrap();
    s.install(GRANT, GRANT, 1, CTL | CREATE, true).unwrap();
    s
}
fn setup() -> (Space<256>, UserModule, [u8; 4096]) {
    let mut s = space();
    let mut rx = [0xaf; 4096];
    let mut gna = [0xee; 4096];
    let m = UserModule::create(&mut s, &boot(), layout(), GRANT, &mut rx, &mut gna).unwrap();
    assert_eq!(word(&gna, 0), 0x31414e47);
    assert_ne!(word(&gna, 1), 0);
    assert_eq!(word(&gna, 4), layout().base + GNA + PAGE);
    assert_eq!(word(&gna, 5), PAGE);
    assert!(gna[48..].iter().all(|v| *v == 0));
    assert_eq!(word(&rx, 5), layout().tx());
    assert_eq!(word(&rx, 6), layout().tx() + PAGE);
    for i in [37, 41, 47] {
        assert_eq!(word(&rx, i), 0);
    }
    (s, m, rx)
}

#[test]
fn registration_refuses_aliases_and_unaligned_or_out_of_image_entry() {
    let l = layout();
    for bad in [
        Layout { code: 0, ..l },
        Layout {
            base: u64::MAX - 0xfff,
            ..l
        },
        Layout {
            root: l.physical[2] + PAGE,
            ..l
        },
        Layout {
            physical: [l.physical[0]; 3],
            ..l
        },
        Layout { data: BIG, ..l },
        Layout {
            entry: l.base + l.code,
            ..l
        },
        Layout {
            entry: l.entry + 2,
            ..l
        },
        Layout { ro: 1, ..l },
    ] {
        assert!(bad.check(&boot()).is_err());
    }
    let mut bad = boot();
    bad.machine = 62;
    assert_eq!(l.check(&bad), Err(INVALID));
}
#[test]
fn local_grants_and_stopped_entry_are_tied_to_space_and_decision() {
    let (mut s, mut m, _) = setup();
    let r = layout();
    assert_eq!(m.run(&s, r.root, 1), Err(BUSY));
    assert_eq!(m.ready(&space()), Err(DENIED));
    let g = m.grants().unwrap();
    assert_eq!(
        g.map(|(kind, index, _, rights, _)| (kind, index, rights)),
        [
            (1, 0, RECV),
            (2, 0, SEND),
            (3, 0, RECV),
            (3, 1, RECV),
            (3, 2, RECV)
        ]
    );
    for (_, _, h, rights, generation) in g {
        assert_ne!(h, ADMIN);
        assert_ne!(h, PROXY);
        let v = m.thread.local.lookup(h).unwrap();
        assert_eq!((v.ty, v.rights, v.branch), (6, rights, generation));
    }
    m.ready(&s).unwrap();
    assert_eq!(m.ready(&s), Err(BUSY));
    assert_eq!(m.run(&s, r.root + PAGE, 1), Err(DENIED));
    let (pc, sp, args) = m.run(&s, r.root, 1).unwrap();
    assert_eq!(args, [r.base + GNA, 64, PROXY, r.tx() + PAGE]);
    assert_eq!(m.thread.local.lookup(PROXY).unwrap().rights, SEND);
    assert!(m.thread.local.lookup(ADMIN).is_err());
    assert_eq!(m.retire(&mut s), Err(BUSY));
    assert_eq!(m.save(2, pc, sp), Err(STALE));
    m.save(1, pc + 4, sp - 16).unwrap();
    assert_eq!(m.run(&s, r.root, 1), Err(DENIED));
    m.retire(&mut s).unwrap();
    assert!(m.grants().is_err());
    assert!(m.ready(&s).is_err());
}

#[test]
fn lifecycle_uses_real_reply_and_cq_with_no_replayed_preparation() {
    let (mut s, mut m, mut rx) = setup();
    let l = layout();
    m.ready(&s).unwrap();
    let mut last = 0;
    for (i, (method, business)) in [(1, 0), (2, 0), (3, 0), (4, 6), (4, 0), (5, 0)]
        .into_iter()
        .enumerate()
    {
        let op = i as u64 + 1;
        let args = [7, 3, op];
        assert!(m.begin(method + 1, args, &mut rx).is_err());
        if i > 0 {
            assert!(m.begin(method, [7, 4, op], &mut rx).is_err());
        }
        let mut c = m.begin(method, args, &mut rx).unwrap();
        let control = &rx[1024..];
        assert_eq!(word(control, 0), 0x1_31434947);
        assert_eq!(word(control, 1), 0x0001_00a0_0000_0601);
        let id = word(control, 4);
        assert!(id > last);
        last = id;
        assert_eq!(word(control, 8), method);
        assert_eq!(word(control, 9), 24);
        assert_eq!(core::array::from_fn(|j| word(control, 12 + j)), args);
        let (pc, sp, _) = c.run(&s, l.root, op).unwrap();
        c.save(op, pc + 4, sp - 32).unwrap();
        c.complete(id, business).unwrap();
        assert_eq!(m.outcome(method, args), Ok(business));
        assert_eq!(m.outcome(method + 1, args), Err(STALE));
        assert!(m.begin(method, args, &mut rx).is_err());
        if method < 5 {
            assert_eq!(m.retire(&mut s), Err(BUSY));
        }
    }
    assert_eq!(m.run(&s, l.root, 7), Err(BUSY));
    m.retire(&mut s).unwrap();
}
#[test]
fn unresolved_reply_or_invalid_context_never_release_backing() {
    for action in 0..4 {
        let (mut s, mut m, mut rx) = setup();
        let l = layout();
        m.ready(&s).unwrap();
        let mut q = m.begin(1, [7, 3, 1], &mut rx).unwrap();
        let (pc, sp, _) = q.run(&s, l.root, 1).unwrap();
        if action == 0 {
            assert_eq!(q.save(1, l.base + l.code, sp), Err(INVALID));
            drop(q);
        } else {
            q.save(1, pc + 4, sp).unwrap();
            let id = word(&rx[1024..], 4);
            match action {
                1 => drop(q),
                2 => assert_eq!(q.complete(id + 1, 0), Err(STALE)),
                _ => assert_eq!(q.complete(id, 9), Err(BAD_ABI)),
            }
        }
        assert!(m.run(&s, l.root, 2).is_err());
        assert!(m.retire(&mut s).is_err());
        assert_eq!(m.outcome(1, [7, 3, 1]), Err(BUSY));
    }
}
#[test]
fn exports_rollback_collision_and_old_binding_refused() {
    let mut a = Space::<32>::new(1);
    a.install(10, 1, 6, SEND, false).unwrap();
    assert!(matches!(Exports::install(&mut a), Err(BUSY)));
    a.close(10).unwrap();
    let e = Exports::install(&mut a).unwrap();
    let g = e.grants(&a).unwrap();
    let mut other = Space::<32>::new(1);
    let _ = Exports::install(&mut other).unwrap();
    assert_eq!(e.grants(&other), Err(DENIED));
    a.close(g[0].2).unwrap();
    assert!(e.grants(&a).is_err());
}

fn hosted(root: &mut Space<256>, n: u64) -> Hosted {
    const V: u64 = 0xffff_ffff_8000_0000;
    struct Kernel;
    impl Image for Kernel {
        fn executable(&self, pc: u64) -> bool {
            (V..V + 0x100000).contains(&pc)
        }
    }
    let mut b = boot();
    b.image = &Kernel;
    b.image_va = V;
    b.features = 1 << 10;
    let base = V + 0x200000 + n * 0x1000000;
    let cfg = HostedConfig {
        code: [base, PAGE],
        ro: [base + PAGE, PAGE],
        data: [base + 2 * PAGE, PAGE],
        stack: [base + 0x100000, 16384],
        tx: base + BIG,
        rx: base + BIG + PAGE,
        entry: base + 0x20,
        tls: base + 2 * PAGE + 64,
        invoke_va: V + 0x400,
    };
    Hosted::create(root, &b, 100, &cfg, &mut [0; 4096]).unwrap()
}

#[test]
fn view_binding_and_receipts_for_both_placements() {
    for user in [false, true] {
        let (mut root, mut module, _) = setup();
        let mut server = hosted(&mut root, 0);
        let mut kernel = hosted(&mut root, 1);
        let mut exports = Exports::install(kernel.space_mut()).unwrap();
        let mut v = ViewLink::install(server.space_mut()).unwrap();
        let [(3, 1, recv, RECV, _)] = v.grants(server.space_mut()).unwrap() else {
            panic!()
        };
        let oid = server.space_mut().lookup(recv).unwrap().oid;
        let send = if user {
            v.bind_user(&mut module).unwrap();
            let h = module.grants().unwrap()[1].2;
            module.thread.local.lookup(h).unwrap()
        } else {
            v.bind_kernel(&mut kernel, &mut exports).unwrap();
            let h = exports.grants(kernel.space_mut()).unwrap()[0].2;
            kernel.space_mut().lookup(h).unwrap()
        };
        assert_eq!((send.oid, send.ty, send.rights), (oid, 6, SEND));
        assert!(v.bind_user(&mut module).is_err());
        let owner = v.principal();
        let session = v.session();
        for (method, version, after, code) in
            [(1, 0, 0, 0), (2, 9, 11, 0), (2, 8, 9, 4), (3, 0, 0, 0)]
        {
            let enter = |h: &mut Hosted, w: &mut [u64; 32]| {
                assert_eq!(w[..8], [method, owner, session, version, after, 0, 0, 0]);
                h.enter(&root)?;
                w[8..16].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
                h.leave(&root)?;
                Ok(code)
            };
            let reply = if user {
                v.call_user(&mut module, &mut server, method, version, after, enter)
            } else {
                v.call_kernel(&mut kernel, &mut server, method, version, after, enter)
            }
            .unwrap();
            let body = match (method, code) {
                (1, 0) => [1, 2, 3, 4, 0, 0, 0, 0],
                (2, 0) => [1, 2, 3, 4, 5, 6, 7, 8],
                _ => [0; 8],
            };
            assert_eq!(reply, (code, body));
        }
        assert!(
            v.call_kernel(&mut kernel, &mut server, 1, 0, 0, |_, _| panic!())
                .is_err()
        );
        assert!(
            v.call_user(&mut module, &mut server, 1, 0, 0, |_, _| panic!())
                .is_err()
        );
        v.retire(server.space_mut()).unwrap();
        assert!(server.space_mut().lookup(recv).is_err());
        exports.retire(kernel.space_mut()).unwrap();
        module.retire(&mut root).unwrap();
        kernel.retire(&mut root).unwrap();
        server.retire(&mut root).unwrap();
    }
}
