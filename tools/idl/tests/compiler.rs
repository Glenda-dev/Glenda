use glenda_idl::{Catalog, Direction, Type, wire::*};

fn catalog() -> Catalog {
    Catalog::load(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../interfaces"))
        .unwrap()
}

#[test]
fn name_resolution_does_not_depend_on_input_order() {
    let types = "library a.b@1.0.0 struct Pair { x u32, y bool } enum Mode { Slow = 2, Fast = 4 }";
    let use_types = "library c@1.0.0 using a.b@1.0.0 as ab
        struct Item { pairs array<ab.Pair,2>, mode ab.Mode }
        protocol Service { 12 submit(item Item) -> ab.Pair }";
    let rights = "library c@1.0.0 rights Service.use = { submit }";
    let catalog = Catalog::compile([use_types, types, rights]).unwrap();
    let reordered = Catalog::compile([rights, types, use_types]).unwrap();
    assert_eq!(
        serde_json::to_vec(&catalog).unwrap(),
        serde_json::to_vec(&reordered).unwrap()
    );
    let method = &catalog.protocol("c.Service@1.0.0").unwrap().methods[&12];
    assert_eq!((method.request_bytes, method.reply_bytes), (14, 5));
    assert!(method.fixed_values() && !method.short && !method.call);
    let new_types = types.replace("Slow = 2", "Slow = 3");
    let changed = Catalog::compile([rights, &new_types, use_types]).unwrap();
    assert_ne!(
        catalog.libraries["c@1.0.0"].digest,
        changed.libraries["c@1.0.0"].digest
    );
    let binding = catalog.resolve("c.Service@1", "use", None).unwrap();
    let mut payload = [0; 64];
    payload[10] = 2;
    let mut req = Request {
        service_op: 12,
        length: 14,
        payload: &payload,
        attachments: &[],
        now: 0,
        deadline: 10,
    };
    catalog.check_request(&binding, &req).unwrap();
    let mut invalid = payload;
    invalid[9] = 2;
    req.payload = &invalid;
    assert!(catalog.check_request(&binding, &req).is_err());
    req.payload = &[0; 64];
    assert!(catalog.check_request(&binding, &req).is_err());
    assert!(changed.check_request(&binding, &req).is_err());
}

#[test]
fn invalid_declarations_fail_closed() {
    let invalid = [
        "unknown Something {}",
        "struct Bad { x u32, x u32 }",
        "struct Bad { grant u64 }",
        "struct Bad { data bytes[0] }",
        "struct Bad { data array<u64,4294967295> }",
        "struct Bad { field Bad }",
        "struct Bad { field Other } struct Other { x Bad }",
        "struct Bad { field borrow cap<Frame, Q> }",
        "struct Bad { field Wrong }",
        "error Error { Negative = 0 }",
        "error Error { Overflow = 2147483648 }",
        "enum State { First = 2, Second = 2 }",
        "protocol A { 1 f() -> () 1 g() -> () }",
        "protocol A { 1 f() -> () reserved 1 }",
        "protocol A { reserved 1 1 f() -> () }",
        "protocol A { 1 f() -> () 2 f() -> () }",
        "protocol A { 1 foo_bar() -> () 2 foo__bar() -> () }",
        "protocol A { 0 f() -> () }",
        "protocol A { 4294967296 f() -> () }",
        "protocol A { 1 f(x u64) -> () ! Bad }",
        "protocol A { 1 f(x u64) -> () [retry] }",
        "protocol A { 1 f() -> () [idempotent] [deduplicated] }",
        "protocol A { 1 f(x bytes[65]) -> () }",
        "protocol A { 1 f(x bytes[49]) -> () [deduplicated] }",
        "protocol A { 1 f(x bytes[48]) -> bytes[65] }",
        "protocol A { 1 f(x out bytes[count], count u32) -> () }",
        "protocol A { 1 f(count u64, x out bytes[count]) -> () }",
        "protocol A { 1 f(x borrow cap<Frame,CTl>) -> () }",
        "protocol A { 1 f(x borrow cap<Frame,GIVE>) -> () }",
        "protocol A { 1 f(x borrow cap<Thread,MAP>) -> () }",
        "protocol A { 1 f(x borrow cap<Notification,SIGNAL+SIGNAL>) -> () }",
        "protocol A { 1 f(x borrow client<A, bad>) -> () }",
        "protocol A { 1 f() -> grant client<Wrong, all> }",
        "protocol A { 1 f() -> () } rights A.all = { f,f }",
        "protocol A { 1 f() -> () } rights A.all = { g }",
        "protocol A { 1 f() -> () } rights A.all = { }",
        "protocol A { 1 f() -> () } rights A.all = { f } rights A.all = { f }",
    ];
    for source in invalid {
        let text = format!("library test@1.0.0 {source}");
        assert!(Catalog::compile([&*text]).is_err(), "accepted {text}");
    }
    assert!(
        Catalog::compile([
            "library a@1.0.0 using b@1.0.0 as b",
            "library b@1.0.0 using a@1.0.0 as a"
        ])
        .is_err()
    );
    for (count, ty) in [(17, "borrow cap<Frame, R>"), (65, "in bytes[n]")] {
        let params = (0..count)
            .map(|n| format!("x{n} {ty}"))
            .collect::<Vec<_>>()
            .join(", ");
        let text = format!("library a@1.0.0 protocol A {{ 1 f(n u32,{params}) -> () }}");
        assert!(Catalog::compile([&*text]).is_err());
    }
}

#[test]
fn fixed_payload_limits_and_attachment_order() {
    let catalog = Catalog::compile(["library test@1.0.0 protocol Example {
        1 max(d bytes[64]) -> bytes[64]
        2 copy(n u32, buf out bytes[n], event borrow cap<Notification,SIGNAL>, f borrow cap<Frame,Q+R>, other in bytes[n]) -> u32
        3 sync(d bytes[48]) -> () [deduplicated]
        4 small(a u8, b bool) -> i16
        5 bigger(a u8, b bool, c i8) -> u64
    }"]).unwrap();
    let methods = &catalog.protocol("test.Example@1.0.0").unwrap().methods;
    assert_eq!(
        (methods[&1].request_bytes, methods[&1].reply_bytes),
        (64, 64)
    );
    assert_eq!(
        methods[&2]
            .params
            .iter()
            .skip(1)
            .map(|p| p.offset)
            .collect::<Vec<_>>(),
        [2, 0, 1, 3]
    );
    assert_eq!(methods[&3].request_bytes, 64);
    assert!(!methods[&2].fixed_values() && !methods[&3].fixed_values());
    assert!(methods[&4].short && methods[&4].call);
    assert!(!methods[&5].short && methods[&5].call);
}

#[test]
fn named_rights_are_narrowed_without_widening_or_aliasing() {
    let catalog = catalog();
    let exact = "glenda.storage.Block@1.2.0";
    let requirement = "glenda.storage.Block@1.1";
    let only = ["read".into(), "flush".into(), "write".into(), "info".into()];
    let binding = catalog
        .bind(exact, requirement, "read-write", Some(&only))
        .unwrap();
    assert_eq!(binding.methods, [1, 2, 3, 4]);
    assert_eq!(
        binding,
        catalog
            .resolve(requirement, "read-write", Some(&only))
            .unwrap()
    );
    assert!(
        catalog
            .resolve(requirement, "read-only", Some(&["discard".into()]))
            .is_err()
    );
    assert!(
        catalog
            .resolve(
                requirement,
                "read-only",
                Some(&["read".into(), "read".into()])
            )
            .is_err()
    );
    assert!(
        catalog
            .resolve(requirement, "read-only", Some(&[]))
            .is_err()
    );
    assert!(catalog.resolve(requirement, "bogus", None).is_err());
    assert!(
        catalog
            .bind(exact, "glenda.storage.Block@2", "read-only", None)
            .is_err()
    );
    assert!(
        catalog
            .bind(exact, "glenda.net.Link@1", "read-only", None)
            .is_err()
    );
    assert!(catalog.protocol(requirement).is_err());
}

#[test]
fn block_read_vector_checks_direction_capacity_and_deadline() {
    let catalog = catalog();
    let binding = catalog
        .resolve("glenda.storage.Block@1", "read-only", None)
        .unwrap();
    let mut raw = [0; 64];
    raw[..12].copy_from_slice(&[0, 32, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0]);
    let dst = Type::Buffer {
        direction: Direction::Out,
        count: "count".to_owned(),
    };
    let src = Type::Buffer {
        direction: Direction::In,
        count: "count".to_owned(),
    };
    let valid = Attachment {
        kind: &dst,
        capacity: 4096,
        until: 60,
    };
    let parts = [valid.clone()];
    let request = Request {
        service_op: 2,
        length: 12,
        payload: &raw,
        attachments: &parts,
        now: 10,
        deadline: 60,
    };
    catalog.check_request(&binding, &request).unwrap();
    for part in [
        Attachment {
            kind: &src,
            ..valid.clone()
        },
        Attachment {
            capacity: 4095,
            ..valid.clone()
        },
        Attachment {
            until: 61,
            ..valid.clone()
        },
        Attachment {
            until: 10,
            ..valid.clone()
        },
    ] {
        assert!(
            catalog
                .check_request(
                    &binding,
                    &Request {
                        attachments: &[part],
                        ..request
                    }
                )
                .is_err()
        );
    }
    assert!(
        catalog
            .check_request(
                &binding,
                &Request {
                    attachments: &[],
                    ..request
                }
            )
            .is_err()
    );
    assert!(
        catalog
            .check_request(
                &binding,
                &Request {
                    service_op: 5,
                    ..request
                }
            )
            .is_err()
    );
    let reply = Reply {
        status: 0,
        business: 0,
        value: 4096,
        length: 0,
        payload: &[0; 64],
    };
    assert_eq!(
        catalog.check_reply(&binding, 2, None, &reply).unwrap(),
        Outcome::Success
    );
    assert!(
        catalog
            .check_reply(
                &binding,
                2,
                None,
                &Reply {
                    business: 1,
                    ..reply
                }
            )
            .is_err()
    );
    assert!(
        catalog
            .check_reply(
                &binding,
                2,
                None,
                &Reply {
                    value: 1 << 32,
                    ..reply
                }
            )
            .is_err()
    );
    assert_eq!(
        catalog
            .check_reply(
                &binding,
                2,
                None,
                &Reply {
                    status: -7,
                    ..reply
                }
            )
            .unwrap(),
        Outcome::Core(-7)
    );
}

#[test]
fn grant_echo_and_scalar_extension_are_checked() {
    let catalog = catalog();
    let fs = catalog
        .resolve("glenda.fs.FileSystem@1", "lookup", None)
        .unwrap();
    let mut payload = [0; 64];
    payload[..16].fill(7);
    let reply = Reply {
        status: 0,
        business: 0,
        value: 0,
        length: 16,
        payload: &payload,
    };
    assert_eq!(
        catalog.check_reply(&fs, 1, Some(&[7; 16]), &reply).unwrap(),
        Outcome::Success
    );
    assert!(catalog.check_reply(&fs, 1, Some(&[3; 16]), &reply).is_err());
    assert!(catalog.check_reply(&fs, 1, None, &reply).is_err());
    let files = catalog.resolve("glenda.unix.Files@1", "all", None).unwrap();
    let signed = Reply {
        status: 0,
        business: 0,
        value: u64::MAX,
        length: 0,
        payload: &[0; 64],
    };
    assert_eq!(
        catalog.check_reply(&files, 3, None, &signed).unwrap(),
        Outcome::Success
    );
    assert!(
        catalog
            .check_reply(
                &files,
                3,
                None,
                &Reply {
                    value: u32::MAX as u64,
                    ..signed
                }
            )
            .is_err()
    );
    assert!(
        catalog
            .check_reply(
                &files,
                3,
                None,
                &Reply {
                    value: 0,
                    business: 41,
                    ..signed
                }
            )
            .is_err()
    );
}

#[test]
fn go_supervisor_target_has_exact_b2_shape_and_scopes() {
    use glenda_idl::Retry;
    use std::collections::BTreeSet;
    let c = catalog();
    let p = c.protocol("glenda.platform.Target@1.0.0").unwrap();
    let scopes = [
        ("runtime", 1..=3),
        ("node", 4..=6),
        ("network", 0x101..=0x112),
        ("volume", 0x204..=0x206),
        ("application", 0x210..=0x215),
        ("movement", 0x216..=0x21d),
        ("persona", 0x230..=0x232),
        ("web", 0x240..=0x249),
        ("web-movement", 0x250..=0x25d),
        ("web-session", 0x25e..=0x25e),
    ];
    let mut covered = BTreeSet::new();
    assert_eq!(p.rights.len(), scopes.len());
    for (scope, methods) in scopes {
        assert_eq!(p.rights[scope], methods.clone().collect::<Vec<_>>());
        for n in methods {
            assert!(covered.insert(n));
            let m = &p.methods[&n];
            assert!(m.fixed_values() && !m.short && !m.call);
            assert_eq!(m.retry, Retry::Never);
            assert_eq!(m.errors.as_deref(), Some("unix.UnixError"));
            assert_eq!(m.result, Type::Scalar("u64".into()));
            // The B2 proxy supplies the extra 8-byte GNA1 handle.
            assert_eq!((8 + m.request_bytes, m.reply_bytes), (40, 0));
            assert_eq!(m.params.len(), 4);
            for (i, f) in m.params.iter().enumerate() {
                assert_eq!((f.offset, f.bytes), (8 * i as u32, 8));
                assert_eq!(f.ty, Type::Scalar("u64".into()));
            }
        }
    }
    assert_eq!(covered.len(), p.methods.len());
}
