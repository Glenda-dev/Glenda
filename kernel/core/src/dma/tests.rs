use super::*;

struct Hal {
    root: Root,
    map: Mapping,
    bound: Option<Key>,
    work: bool,
    pending: bool,
    fail: bool,
    deny: bool,
    blocks: usize,
    sync: Option<(u64, u64, u64, Phase)>,
    done: Option<(u64, bool, u64)>,
}
impl Hardware for Hal {
    fn root(&self, oid: u64) -> Result<Root> {
        if oid == self.root.oid {
            Ok(self.root)
        } else {
            Err(STALE)
        }
    }
    fn mapping(&self, r: Root, id: u64) -> Result<Mapping> {
        assert_eq!(r, self.root);
        if id == self.map.id {
            Ok(self.map)
        } else {
            Err(STALE)
        }
    }
    fn attach(&mut self, k: Key, r: Root) -> Result<()> {
        assert_eq!(self.bound, None);
        assert!(!self.work);
        assert_eq!(r, self.root);
        assert_eq!(k.group, 32);
        assert_eq!(k.root, r.oid);
        if self.deny {
            return Err(DENIED);
        }
        self.bound = Some(k);
        Ok(())
    }
    fn start(&mut self, k: Key, r: Root) -> Result<()> {
        assert_eq!(Some(k), self.bound);
        assert_eq!(r, self.root);
        assert!(!self.work);
        if self.deny {
            return Err(UNSUPPORTED);
        }
        self.work = true;
        Ok(())
    }
    fn block(&mut self, k: Key) -> Result<()> {
        assert_eq!(Some(k), self.bound);
        self.work = false;
        self.blocks += 1;
        Ok(())
    }
    fn drain(&mut self, k: Key, op: Drain) -> Result<()> {
        assert_eq!(Some(k), self.bound);
        assert!(!self.work);
        if self.pending {
            return Err(AGAIN);
        }
        if self.fail {
            return Err(UNSUPPORTED);
        }
        if op != Drain::Stop {
            self.bound = None;
        }
        Ok(())
    }
    fn sync(&mut self, r: Root, m: Mapping, o: u64, n: u64, p: Phase) -> Result<()> {
        assert_eq!(r, self.root);
        assert_eq!(m, self.map);
        self.sync = Some((m.access, o, n, p));
        Ok(())
    }
    fn resolve(&mut self, k: Key, f: Fault, retry: bool, version: u64) -> Result<()> {
        assert_eq!(Some(k), self.bound);
        self.done = Some((f.cookie, retry, version));
        Ok(())
    }
}
struct Test {
    space: Space<8>,
    n: Notification<2>,
    g: Group<2, 2>,
    out: Control,
    hw: Hal,
}
const OWNER: u64 = 70;
impl Test {
    fn new() -> Self {
        let mut space = Space::new(1);
        for (h, oid, ty, rights) in [
            (1, 100, 4, DOMAIN | 8 | 1),
            (2, 200, 3, ROOT | MAP | 8),
            (3, 300, 7, SIGNAL | 8192 | 8),
            (4, 400, 4, DOMAIN),
            (5, 100, 4, 16),
            (6, 200, 3, MAP),
            (7, 200, 3, ROOT),
        ] {
            space.install(h, oid, ty, rights, false).unwrap();
        }
        Test {
            space,
            n: Notification::new(300),
            g: Group::new(100, 32, 39, 4096, RESET | REPLAY).unwrap(),
            out: [77; 1024],
            hw: Hal {
                root: Root {
                    oid: 200,
                    authority: 100,
                    domain: 2,
                    bits: 39,
                    shift: 12,
                    version: 1,
                },
                map: Mapping {
                    root: 200,
                    id: 9,
                    base: (1 << 39) - 4096,
                    bytes: 4096,
                    access: WRITE,
                },
                bound: None,
                work: false,
                pending: false,
                fail: false,
                deny: false,
                blocks: 0,
                sync: None,
                done: None,
            },
        }
    }
    fn invoke(&mut self, h: u64, op: u64, args: [u64; 4]) -> Wait {
        self.g.invoke(
            Caller {
                space: &mut self.space,
                subject: OWNER,
                notify: &self.n,
                allowed: 4,
                now: 10,
                out: &mut self.out,
            },
            Request {
                number: INVOKE,
                handle: h,
                method: op,
                args,
            },
            &mut self.hw,
        )
    }
    fn call(&mut self, h: u64, op: u64, args: [u64; 4]) -> Reply {
        let Wait::Ready(r) = self.invoke(h, op, args) else {
            panic!("unexpected sleeper")
        };
        r
    }
    fn bind(&mut self) -> Key {
        let r = self.call(1, 0x430, [2, 3, 4, 0]);
        let b = self.hw.bound.unwrap();
        assert_eq!(r, Reply(0, b.binding, b.generation));
        b
    }
    fn op(&mut self, k: Key, op: u64) -> Reply {
        self.call(1, op, [k.binding, k.generation, 0, 0])
    }
    fn start(&mut self) -> Key {
        let k = self.bind();
        assert_eq!(self.op(k, 0x431), Reply(0, 0, 0));
        k
    }
    fn record(&mut self, k: Key, i: u64, replay: bool) -> Result<()> {
        let f = Fault {
            requester: 56,
            iova: 4096 * i,
            access: READ,
            reason: 1,
            replay,
            version: 1,
            time_ns: 11 + i,
            cookie: 700 + i,
        };
        self.g
            .record(&self.space, &mut self.n, 4, k, f, &mut self.hw)
    }
    fn next(&mut self, k: Key, deadline: u64) -> Reply {
        self.call(1, 0x435, [k.binding, deadline, 0, 0])
    }
    fn wait(&mut self, k: Key, d: u64) -> u64 {
        let Wait::Sleeping(w) = self.invoke(1, 0x435, [k.binding, d, 0, 0]) else {
            panic!("wait not parked")
        };
        w
    }
    fn resume(&mut self, id: u64, time: u64, cancel: bool) -> Result<Reply> {
        self.g
            .resume(&self.space, OWNER, id, time, cancel, &mut self.out)
    }
    fn resolve(&mut self, k: Key, id: u64, a: u64, v: u64) -> Reply {
        self.call(1, 0x436, [k.binding, id, a, v])
    }
    fn progress(&mut self) -> Result<()> {
        self.g.progress(&mut self.space, &mut self.hw)
    }
    fn word(&self, i: usize) -> u64 {
        u64::from_le_bytes(self.out[i * 8..i * 8 + 8].try_into().unwrap())
    }
}
#[test]
fn authorization_and_rollback() {
    let mut t = Test::new();
    for (h, args, code) in [
        (4, [2, 3, 4, 0], DENIED),
        (5, [2, 3, 4, 0], DENIED),
        (2, [2, 3, 4, 0], WRONG_TYPE),
        (1, [6, 3, 4, 0], DENIED),
        (1, [2, 3, 8, 0], DENIED),
        (1, [2, 3, 0, 0], INVALID),
        (1, [2, 3, 4, 1], INVALID),
    ] {
        assert_eq!(t.call(h, 0x430, args), Reply::error(code));
    }
    t.hw.root.domain = 1;
    assert_eq!(t.call(1, 0x430, [2, 3, 4, 0]), Reply::error(DENIED));
    t.hw.root.domain = 2;
    t.hw.root.authority = 44;
    assert_eq!(t.call(1, 0x430, [2, 3, 4, 0]), Reply::error(DENIED));
    t.hw.root.authority = 100;
    t.hw.deny = true;
    for _ in 0..10 {
        assert_eq!(t.call(1, 0x430, [2, 3, 4, 0]), Reply::error(DENIED));
    }
    t.hw.deny = false;
    let k = t.bind();
    assert_eq!(t.call(1, 0x430, [2, 3, 4, 0]), Reply::error(BUSY));
    assert_eq!(
        t.op(
            Key {
                generation: k.generation + 1,
                ..k
            },
            0x431
        ),
        Reply::error(STALE)
    );
    assert_eq!(t.op(k, 0x431 | (1 << 32)), Reply::error(INVALID));
    t.hw.deny = true;
    assert_eq!(t.op(k, 0x431), Reply::error(UNSUPPORTED));
    assert!(!t.hw.work);
}
#[test]
fn directions_and_checked_byte_ranges() {
    let mut t = Test::new();
    assert_eq!(t.call(6, 0x314, [9, 4095, 1, 1]), Reply(0, 0, 0));
    assert_eq!(t.hw.sync, Some((WRITE, 4095, 1, Phase::Device)));
    t.hw.map.access = READ;
    assert_eq!(t.call(2, 0x314, [9, 0, 4096, 2]), Reply(0, 0, 0));
    assert_eq!(t.hw.sync, Some((READ, 0, 4096, Phase::Cpu)));
    t.hw.sync = None;
    for (h, args, code) in [
        (7, [9, 0, 1, 1], DENIED),
        (1, [9, 0, 1, 1], WRONG_TYPE),
        (2, [8, 0, 1, 1], STALE),
        (2, [9, 4096, 1, 1], RANGE),
        (2, [9, u64::MAX, 2, 1], RANGE),
        (2, [9, 0, 0, 1], INVALID),
        (2, [9, 0, 2, 3], INVALID),
    ] {
        assert_eq!(t.call(h, 0x314, args), Reply::error(code));
    }
    t.hw.map.base = 1 << 39;
    assert_eq!(t.call(2, 0x314, [9, 0, 8, 1]), Reply::error(RANGE));
    t.hw.map.access = 128;
    assert_eq!(t.call(2, 0x314, [9, 0, 8, 1]), Reply::error(DENIED));
    assert!(t.hw.sync.is_none());
}
#[test]
fn stop_and_reset_hold_their_tickets_until_confirmed() {
    let mut t = Test::new();
    let k = t.start();
    for op in [0x432, 0x434] {
        t.hw.pending = true;
        let r = t.op(k, op);
        assert_eq!(r.0, -16);
        assert!(!t.hw.work);
        assert_eq!(t.op(k, 0x431), Reply::error(BUSY));
        assert_eq!(t.progress(), Err(AGAIN));
        assert_eq!(t.space.finish_reply(OWNER, r.1), Err(AGAIN));
        assert_eq!(t.space.finish_reply(OWNER + 1, r.1), Err(STALE));
        t.hw.pending = false;
        t.progress().unwrap();
        assert_eq!(t.space.finish_reply(OWNER, r.1), Ok(Reply(0, 0, 0)));
        assert_eq!(t.space.finish_reply(OWNER, r.1), Err(STALE));
        if op == 0x432 {
            assert_eq!(t.op(k, 0x431).0, 0);
        }
    }
    assert_eq!(t.op(k, 0x431), Reply::error(STALE));
    let next = t.start();
    assert_ne!(next.binding, k.binding);
    assert_ne!(next.generation, k.generation);
    assert_eq!(t.record(k, 1, false), Err(STALE));
    assert_eq!(t.op(k, 0x433), Reply::error(STALE));
    let ticket = t.op(next, 0x433).1;
    t.progress().unwrap();
    assert_eq!(t.space.finish_reply(OWNER, ticket), Ok(Reply(0, 0, 0)));
}
#[test]
fn revocation_during_stop_also_drains_translations() {
    for handle in [1, 2, 3] {
        let mut t = Test::new();
        let k = t.start();
        let ticket = t.op(k, 0x432).1;
        let rev = t.space.revoke(OWNER, handle).unwrap();
        assert_eq!(t.progress(), Err(AGAIN));
        assert_eq!(t.space.finish(OWNER, rev), Err(AGAIN));
        assert!(t.hw.bound.is_some());
        t.progress().unwrap();
        assert!(t.hw.bound.is_none());
        assert_eq!(
            t.space.finish_reply(OWNER, ticket),
            Ok(Reply::error(REVOKED))
        );
        t.space.finish(OWNER, rev).unwrap();
    }
}
#[test]
fn failed_stop_isolates_and_pins() {
    let mut t = Test::new();
    let k = t.start();
    t.hw.fail = true;
    let ticket = t.op(k, 0x433).1;
    t.progress().unwrap();
    assert_eq!(
        t.space.finish_reply(OWNER, ticket),
        Ok(Reply::error(QUARANTINED))
    );
    assert_eq!(t.op(k, 0x431), Reply::error(QUARANTINED));
    let rev = t.space.restrict(OWNER, 2, MAP).unwrap();
    assert_eq!(t.g.reap(&mut t.space, false, &mut t.hw), Err(QUARANTINED));
    assert_eq!(t.space.finish(OWNER, rev), Err(AGAIN));
}
#[test]
fn parked_fault_order_access_and_retry() {
    let mut t = Test::new();
    let k = t.start();
    assert_eq!(t.next(k, 0), Reply::error(AGAIN));
    assert_eq!(t.next(k, 10), Reply::error(TIMEOUT));
    assert_eq!(t.out, [77; 1024]);
    let a = t.wait(k, 100);
    let b = t.wait(k, u64::MAX);
    assert_eq!(t.next(k, 20), Reply::error(NO_RESOURCE));
    t.record(k, 1, true).unwrap();
    t.record(k, 2, false).unwrap();
    assert_eq!(t.next(k, 0), Reply::error(AGAIN));
    assert_eq!(t.n.peek(&t.space, 3).unwrap().1, 4);
    let later = t.resume(b, 200, false).unwrap().1;
    assert_eq!(t.word(4), 8192);
    let first = t.resume(a, 200, true).unwrap().1;
    assert!(first < later);
    let words = [first, k.binding, k.generation, 56, 4096, READ, 1, 1, 1, 12];
    for (i, w) in words.into_iter().enumerate() {
        assert_eq!(t.word(i), w);
    }
    assert!(t.out[80..].iter().all(|x| *x == 77));
    assert_eq!(t.resolve(k, first, 1, 1), Reply::error(STALE));
    t.hw.root.version = 2;
    assert_eq!(t.resolve(k, first, 1, 1), Reply::error(STALE));
    assert_eq!(t.resolve(k, first, 1, 2), Reply(0, 0, 0));
    assert_eq!(t.hw.done, Some((701, true, 2)));
    assert_eq!(t.resolve(k, first, 0, 2), Reply::error(STALE));
    assert_eq!(t.resolve(k, later, 1, 2), Reply::error(UNSUPPORTED));
    assert_eq!(t.resolve(k, later, 0, 2), Reply(0, 0, 0));
}
#[test]
fn timeout_cancellation_and_removal() {
    let mut t = Test::new();
    let k = t.start();
    let a = t.wait(k, 15);
    let b = t.wait(k, u64::MAX);
    assert_eq!(t.resume(a, 14, false), Err(AGAIN));
    assert_eq!(t.resume(a, 15, false), Ok(Reply::error(TIMEOUT)));
    assert_eq!(t.resume(b, 15, true), Ok(Reply::error(-13)));
    let c = t.wait(k, u64::MAX);
    t.g.reap(&mut t.space, true, &mut t.hw).unwrap();
    assert_eq!(t.resume(c, 20, false), Ok(Reply::error(REVOKED)));
    assert_eq!(t.call(1, 0x430, [2, 3, 4, 0]), Reply::error(QUARANTINED));
}
#[test]
fn overflow_has_a_non_overwritable_emergency_record() {
    let mut t = Test::new();
    let k = t.start();
    t.record(k, 1, false).unwrap();
    t.record(k, 2, false).unwrap();
    assert_eq!(t.record(k, 3, true), Err(NO_RESOURCE));
    assert!(!t.hw.work);
    assert_eq!(t.record(k, 4, false), Err(NO_RESOURCE));
    for i in 1..=3 {
        let r = t.next(k, 0);
        assert_eq!(r.0, 0);
        assert_eq!(t.word(4), i * 4096);
        assert_eq!(t.word(6), if i == 3 { 4 } else { 1 });
        assert_eq!(t.word(7), 0);
        assert_eq!(t.resolve(k, r.1, 0, 1), Reply(0, 0, 0));
    }
    let ticket = t.op(k, 0x432).1;
    t.progress().unwrap();
    t.space.finish(OWNER, ticket).unwrap();
    assert_eq!(t.op(k, 0x431), Reply::error(BUSY));
}

#[test]
fn forced_retirement_serializes_reuse_and_other_drains() {
    let mut t = Test::new();
    let k = t.start();
    let mut wrong = Test::new();
    wrong.bind();
    assert_eq!(t.g.reap(&mut wrong.space, true, &mut t.hw), Err(STALE));
    assert!(t.hw.work);
    t.hw.pending = true;
    assert_eq!(t.g.reap(&mut t.space, false, &mut t.hw), Err(AGAIN));
    assert_eq!(t.op(k, 0x434), Reply::error(BUSY));
    assert_eq!(t.call(2, 0x314, [9, 0, 10, 1]), Reply::error(BUSY));
    t.hw.pending = false;
    t.g.reap(&mut t.space, false, &mut t.hw).unwrap();
    assert_ne!(t.bind(), k);
}
#[test]
fn ticket_capacity_failure_has_no_side_effects() {
    let mut t = Test::new();
    let k = t.start();
    while t.space.reserve_drain(OWNER, 777).is_ok() {}
    assert_eq!(t.op(k, 0x432), Reply::error(NO_RESOURCE));
    assert!(t.hw.work);
    assert_eq!(t.hw.blocks, 0);
}
#[test]
fn unsupported_reset_and_failed_admission_hold_no_partial_lease() {
    let mut t = Test::new();
    t.g.features = 0;
    let mut held = [0; 6];
    for slot in &mut held {
        *slot = t.space.admit(2, MAP).unwrap();
    }
    assert_eq!(t.call(1, 0x430, [2, 3, 4, 0]), Reply::error(NO_RESOURCE));
    assert!(t.hw.bound.is_none());
    for lease in held {
        t.space.complete(lease).unwrap();
    }
    let k = t.start();
    assert_eq!(t.op(k, 0x434), Reply::error(UNSUPPORTED));
    assert!(t.hw.work);
    let r = t.space.restrict(OWNER, 2, MAP).unwrap();
    assert_eq!(t.op(k, 0x431), Reply::error(REVOKED));
    t.g.reap(&mut t.space, false, &mut t.hw).unwrap();
    t.space.finish(OWNER, r).unwrap();
}
#[test]
fn fault_assignment_expires_before_delivery_and_detach_ends_waits() {
    let mut t = Test::new();
    let k = t.start();
    let a = t.wait(k, 12);
    let b = t.wait(k, 13);
    t.record(k, 1, false).unwrap();
    assert_eq!(t.resume(a, 12, false), Ok(Reply::error(TIMEOUT)));
    assert_eq!(t.resume(b, 20, false).unwrap().0, 0);
    let c = t.wait(k, u64::MAX);
    let ticket = t.op(k, 0x433).1;
    t.progress().unwrap();
    t.space.finish(OWNER, ticket).unwrap();
    let next = t.start();
    t.record(next, 1, false).unwrap();
    assert_eq!(t.resume(c, 20, false), Ok(Reply::error(REVOKED)));
    assert_eq!(t.next(next, 0).0, 0);
    assert_eq!(t.word(1), next.binding);
}
