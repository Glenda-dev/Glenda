use super::*;
use core::sync::atomic::Ordering::Relaxed;

struct Memory {
    d: [AtomicU64; 512],
    e: [AtomicU64; 512],
    keys: [Identity; 4],
}
type Local<'a> = Cpu<'a, 16, 6, 6>;
const NOTIFY: u64 = 6;
const R: u64 = 7;
const A: u64 = 8;
const B: u64 = 9;
fn word(x: &AtomicU64) -> u64 {
    u64::from_le(x.load(Acquire))
}
impl Memory {
    fn new() -> Self {
        Self {
            d: [const { AtomicU64::new(0) }; 512],
            e: [const { AtomicU64::new(0) }; 512],
            keys: core::array::from_fn(|i| Identity::new(107 + i as u64, 1)),
        }
    }
    fn write(&self, i: usize, r: Record) {
        for (dst, x) in self.d[32 + (i & 15) * 8..].iter().zip(r) {
            dst.store(x.to_le(), Release)
        }
    }
    fn event(&self, i: usize) -> Record {
        core::array::from_fn(|j| word(&self.e[32 + 8 * (i & 15) + j]))
    }
    fn pages(&self, id: u64) -> Pages<'_> {
        Pages {
            decision: &self.d,
            events: &self.e,
            frames: [103 + id * 16, 104 + id * 16],
            address: 113,
            va: [4096, 8192],
            granule: 4096,
        }
    }
    fn input(id: u64) -> [u64; 12] {
        [
            3 + 16 * id,
            4 + 16 * id,
            13,
            4096,
            8192,
            4,
            6,
            8,
            7 + id * 16,
            10,
            100,
            0,
        ]
    }
}

fn setup() -> Space<64> {
    let mut s = Space::new(1);
    for (h, ty, r) in [
        (1, 4, SCHED | 16),
        (2, 4, SCHED | 16),
        (3, 2, FRAME),
        (4, 2, FRAME),
        (13, 3, 256),
        (5, 4, 16),
        (6, 7, SIGNAL | 8192),
        (7, 5, RUN),
        (8, 5, RUN),
        (9, 5, RUN),
        (10, 5, RUN),
        (19, 2, FRAME),
        (20, 2, FRAME),
        (23, 5, RUN),
        (11, 4, 16),
        (12, 5, 1),
    ] {
        s.install(h, h + 100, ty, r | 8, false).unwrap()
    }
    s
}
type Ctx<'a> = Context<'a, 64, 2>;
fn context<'a>(s: &'a mut Space<64>, n: &'a mut Notification<2>) -> Ctx<'a> {
    Context {
        space: s,
        target: 1,
        subject: 1,
        allowed: 8,
        notification: n,
        boot_root: true,
        admin: true,
    }
}
fn local<'a>(m: &'a Memory, c: &mut Ctx) -> Local<'a> {
    let mut p = Local::new(0, 1, 101);
    for k in &m.keys {
        p.attach(k, 1, 1).unwrap()
    }
    assert_eq!(p.bind(c, m.pages(0), Memory::input(0), 0), Ok((1, 4096)));
    p
}
fn decision(h: u64, seq: u64, id: u64) -> Record {
    [h, seq, 1, 2, 10, 100, id, 0]
}
fn init<'a>(m: &'a Memory, c: &mut Ctx) -> Local<'a> {
    let mut p = local(m, c);
    assert_eq!(p.budget(c, [80, 100, 1, 0], 0), Ok((2, 100)));
    for h in [R, A, B] {
        assert_eq!(p.ready(c, h, 1, 0), Ok(2))
    }
    p
}
#[test]
fn wire_lengths_and_bind_authority() {
    assert_eq!(bytes(4096, 4096), Ok(266240));
    assert_eq!(bytes(16, 16384), Ok(16384));
    assert_eq!(bytes(15, 4096), Err(INVALID));
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = Local::new(0, 9, 101);
    p.attach(&m.keys[0], 1, 1).unwrap();
    for (k, x, e) in [
        (0, 4, DENIED),
        (0, 7, WRONG_TYPE),
        (4, 4096, RANGE),
        (5, 13, INVALID),
        (7, 16, DENIED),
        (11, 1, INVALID),
    ] {
        let mut r = Memory::input(0);
        r[k] = x;
        assert_eq!(p.bind(&mut c, m.pages(0), r, 0), Err(e));
    }
    c.target = 11;
    assert_eq!(p.bind(&mut c, m.pages(0), Memory::input(0), 0), Err(DENIED));
    c.target = 1;
    m.e[480].store(77, Relaxed);
    m.d[2].store(88, Relaxed);
    assert_eq!(
        p.bind(&mut c, m.pages(0), Memory::input(0), 0),
        Ok((1, 4096))
    );
    let mut expected = [0u64; 512];
    expected[0] = u64::from_le_bytes(*b"GSC1\x01\0\0\0");
    expected[1] = 4 << 32;
    expected[2] = 1;
    expected[3] = 9;
    expected[4] = 4096;
    expected[25] = 1;
    assert_eq!(m.e.each_ref().map(word), expected);
    assert!(m.d.iter().all(|v| word(v) == 0));
}

#[test]
fn accepted_prefix_immutable_and_single_execution() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = init(&m, &mut c);
    assert_eq!(c.notification.peek(c.space, NOTIFY), Ok(Reply(0, 8, 2)));
    assert_eq!(p.schedule(&mut c, 2, 0, 1, 1), Reply::error(STALE));
    m.write(0, decision(A, 2, 9));
    m.write(1, decision(B, 1, 5));
    assert_eq!(p.schedule(&mut c, 1, 0, 2, 1), Reply(STALE, 1, 1));
    assert_eq!(word(&m.e[8]), 1);
    m.write(0, [0; 8]);
    m.write(1, decision(B, 2, 9));
    assert_eq!(p.schedule(&mut c, 1, 1, 1, 1), Reply(STALE, 0, 1));
    m.write(1, decision(B, 2, 5));
    assert_eq!(p.schedule(&mut c, 1, 1, 1, 1), Reply(0, 1, 2));
    let e = p.dispatch(&mut c, 2, 7).unwrap();
    assert_eq!(
        (e.oid, e.seq, e.exec_gen, e.decision, e.deadline),
        (108, 4, 1, 9, 7)
    );
    assert_eq!(p.dispatch(&mut c, 2, 99), Err(BUSY));
    assert_eq!(
        p.finish(&mut c, Execution { cpu_epoch: 3, ..e }, Return::Block, 4),
        Err(STALE)
    );
    assert_eq!(p.finish(&mut c, e, Return::Preempt, 5), Ok(3));
    assert_eq!(p.finish(&mut c, e, Return::Preempt, 6), Err(STALE));
    assert_eq!(m.event(3), [4, 3, 108, 5, 9, 3, 5, 0]);
    assert_eq!(p.accounts[1].unwrap().free, 67);
    assert_eq!(p.acknowledge(&mut c, 1, 5), Err(RANGE));
    assert_eq!(p.acknowledge(&mut c, 1, 4), Ok((4, 4)));
    assert_eq!(p.acknowledge(&mut c, 1, 3), Err(RANGE));
    assert_eq!(p.dispatch(&mut c, 6, 99).unwrap().oid, 109);
}

#[test]
fn conditional_wake_is_ordered_and_missing_wake_never_blocks_others() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = init(&m, &mut c);
    m.write(0, decision(A, 2, 1));
    p.schedule(&mut c, 1, 0, 1, 0);
    let e = p.dispatch(&mut c, 0, 100).unwrap();
    p.finish(&mut c, e, Return::Block, 1).unwrap();
    let mut r = decision(A, 5, 2);
    r[7] = 1;
    m.write(1, r);
    m.write(2, decision(B, 2, 3));
    assert_eq!(p.schedule(&mut c, 1, 1, 2, 1), Reply(0, 2, 3));
    assert_eq!(p.wake(&mut c, 108, 5, 1), Err(AGAIN));
    let other = p.dispatch(&mut c, 1, 100).unwrap();
    assert_eq!(other.oid, 109);
    m.keys[1].post().unwrap();
    assert_eq!(p.wake(&mut c, 108, 5, 2), Ok(6));
    assert_eq!(p.wake(&mut c, 108, 5, 2), Err(STALE));
    p.finish(&mut c, other, Return::Preempt, 2).unwrap();
    m.write(3, decision(B, 5, 4));
    p.schedule(&mut c, 1, 3, 1, 2);
    let chosen = p.dispatch(&mut c, 2, 100).unwrap();
    assert_eq!(chosen.decision, 2);
    m.keys[1].post().unwrap();
    p.finish(&mut c, chosen, Return::Block, 3).unwrap();
    assert_eq!(p.snapshot(108).unwrap().state, State::Ready);
}

#[test]
fn budget_hierarchy_period_debt_and_recall() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = init(&m, &mut c);
    assert_eq!(p.budget(&mut c, [11, 100, 1, 0], 0), Err(AGAIN));
    c.boot_root = false;
    assert_eq!(p.budget(&mut c, [10, 100, 1, 0], 0), Err(DENIED));
    assert_eq!(p.budget(&mut c, [81, 100, 1, 2], 0), Err(AGAIN));
    assert_eq!(p.budget(&mut c, [20, 99, 1, 2], 0), Err(INVALID));
    p.budget(&mut c, [20, 100, 1, 2], 0).unwrap();
    assert_eq!(p.drop_budget(&mut c, 2), Err(BUSY));
    let mut r = decision(A, 2, 1);
    r[3] = 3;
    m.write(0, r);
    p.schedule(&mut c, 1, 0, 1, 0);
    let e = p.dispatch(&mut c, 0, 60).unwrap();
    let ticket = p.drop_budget(&mut c, 3).unwrap();
    assert!(p.needs_recall(c.space, 1));
    assert_eq!(c.space.finish(1, ticket), Err(AGAIN));
    p.finish(&mut c, e, Return::Preempt, 27).unwrap();
    p.poll(&mut c, 27).unwrap();
    assert_eq!(c.space.finish(1, ticket), Ok(()));
    assert_eq!(p.accounts[1].unwrap().free, 53);
    let mut r = decision(B, 2, 2);
    r[4] = 53;
    m.write(1, r);
    assert_eq!(p.schedule(&mut c, 1, 1, 1, 27), Reply(0, 1, 2));
    let e = p.dispatch(&mut c, 27, 99).unwrap();
    assert_eq!(p.finish(&mut c, e, Return::Stop, 130), Ok(103));
    p.poll(&mut c, 130).unwrap();
    assert_eq!(p.accounts[1].unwrap().free, 30);
    assert_eq!(m.event(4)[5], 103);
    assert_eq!(m.event(5)[1], 11);
}

#[test]
fn full_ring_preserves_settlements_and_independent_rescue() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = init(&m, &mut c);
    for i in 0..29 {
        let mut r = decision(A, 2 + i * 3, i + 1);
        r[4] = 1;
        m.write(i as usize, r);
        assert_eq!(p.schedule(&mut c, 1, i, 1, i), Reply(0, 1, i + 1));
        let token = p.dispatch(&mut c, i, 100).unwrap();
        p.finish(&mut c, token, Return::Preempt, i + 1).unwrap();
    }
    assert_eq!(
        (word(&m.e[16]), word(&m.e[25]), word(&m.e[26])),
        (16, 17, 1)
    );
    m.write(29, decision(B, 2, 30));
    assert_eq!(p.schedule(&mut c, 1, 29, 1, 29), Reply(AGAIN, 0, 29));
    let token = p.rescue(&mut c, 107, 30, 100).unwrap();
    assert_eq!(token.deadline, 40);
    p.finish(&mut c, token, Return::Preempt, 34).unwrap();
    let token = p.rescue(&mut c, 107, 34, 100).unwrap();
    assert_eq!(token.deadline, 40);
    p.finish(&mut c, token, Return::Fault(81), 35).unwrap();
    assert_eq!(p.acknowledge(&mut c, 1, 16), Ok((16, 32)));
    for i in 0..16 {
        assert_eq!(m.event(i)[4], 14 + i as u64)
    }
    assert_eq!(word(&m.e[26]), 1);
    assert_eq!(p.acknowledge(&mut c, 1, 32), Ok((32, 33)));
    assert_eq!(m.event(0), [33, 9, 107, 6, 0, 1, 35, 81]);
    assert_eq!(word(&m.e[26]), 0);
}

#[test]
fn move_receipt_stale_epoch_and_old_cpu_replay() {
    let m = Memory::new();
    let dest = Memory::new();
    let rescue = Identity::new(123, 1);
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = init(&m, &mut c);
    let mut q = Local::new(1, 9, 102);
    q.attach(&rescue, 1, 1).unwrap();
    assert_eq!(q.attach(&m.keys[1], 1, 1), Err(BUSY));
    c.target = 2;
    q.bind(&mut c, dest.pages(1), Memory::input(1), 0).unwrap();
    q.budget(&mut c, [80, 100, 1, 0], 0).unwrap();
    c.target = 1;
    m.write(0, decision(A, 2, 1));
    p.schedule(&mut c, 1, 0, 1, 0);
    let old = p.dispatch(&mut c, 0, 100).unwrap();
    assert!(matches!(
        p.export(&mut c, A, 4, 2, q.destination(), 1),
        Err(BUSY)
    ));
    p.finish(&mut c, old, Return::Preempt, 2).unwrap();
    let h = p.export(&mut c, A, 5, 2, q.destination(), 2).unwrap();
    let ticket = h.ticket();
    assert_eq!(p.snapshot(108), Err(DENIED));
    assert_eq!(m.event(4), [5, 8, 108, 6, 0, 0, 2, 1]);
    m.keys[1].post().unwrap();
    c.target = 2;
    let receipt = q.accept(&mut c, h, 3).ok().unwrap();
    assert_eq!(dest.event(0), [1, 7, 108, 7, 0, 0, 3, 0]);
    assert_eq!(q.snapshot(108).unwrap().wakes, 1);
    assert_eq!(c.space.finish_reply(1, ticket), Err(AGAIN));
    c.target = 1;
    p.confirm(&mut c, receipt).unwrap();
    assert_eq!(c.space.finish_reply(1, ticket), Ok(Reply(0, 7, 1)));
    assert_eq!(p.finish(&mut c, old, Return::Preempt, 3), Err(STALE));
    c.target = 2;
    let mut d = decision(A, 7, 1);
    dest.write(0, d);
    assert_eq!(q.schedule(&mut c, 1, 0, 1, 3), Reply(STALE, 0, 0));
    d[2] = 9;
    dest.write(0, d);
    assert_eq!(q.schedule(&mut c, 1, 0, 1, 3), Reply(0, 1, 1));
    let e = q.dispatch(&mut c, 3, 100).unwrap();
    assert_eq!(q.finish(&mut c, old, Return::Block, 4), Err(STALE));
    q.finish(&mut c, e, Return::Block, 4).unwrap();
    let state = q.snapshot(108).unwrap();
    assert_eq!((state.state, state.consumed), (State::Ready, 1));
    c.target = 1;
    let stale = Local::new(1, 8, 102).destination();
    let h = p.export(&mut c, B, 2, 2, stale, 5).unwrap();
    let ticket = h.ticket();
    c.target = 2;
    let proof = q.accept(&mut c, h, 6).err().unwrap();
    assert_eq!(q.snapshot(109), Err(DENIED));
    c.target = 1;
    p.recover(&mut c, proof, 7).unwrap();
    assert_eq!(p.snapshot(109).unwrap().seq, 4);
    assert_eq!(c.space.finish_reply(1, ticket), Ok(Reply::error(STALE)));
}

struct Hal(i64, u64);
impl Retire for Hal {
    fn retire(&mut self, cpu: u32, epoch: u64, log: &Retained<'_>) -> Result<()> {
        assert_eq!(cpu, 0);
        assert_eq!(word(&log.events[2]), epoch);
        self.1 = word(&log.events[16]) + log.unpublished().count() as u64;
        if self.0 == 0 { Ok(()) } else { Err(self.0) }
    }
}
#[test]
fn forced_revocation_waits_for_return_and_retains_facts() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = init(&m, &mut c);
    let mut hal = Hal(AGAIN, 0);
    m.write(0, decision(A, 2, 1));
    m.write(1, decision(B, 2, 2));
    p.schedule(&mut c, 1, 0, 2, 0);
    let run = p.dispatch(&mut c, 0, 100).unwrap();
    let key = c.space.revoke(1, NOTIFY).unwrap();
    assert!(p.needs_recall(c.space, 1));
    assert_eq!(p.retire_window(&mut c, 1, &mut hal), Err(AGAIN));
    assert_eq!(hal.1, 0);
    p.finish(&mut c, run, Return::Exit(17), 1).unwrap();
    assert_eq!(p.retire_window(&mut c, 1, &mut hal), Err(AGAIN));
    assert_eq!(hal.1, 5);
    assert_eq!(m.event(3), [4, 6, 108, 5, 1, 1, 1, 17]);
    assert_eq!(m.event(4), [5, 4, 109, 4, 2, 0, 1, REVOKED as u64]);
    assert_eq!(c.space.finish(1, key), Err(AGAIN));
    hal.0 = 0;
    p.retire_window(&mut c, 2, &mut hal).unwrap();
    assert_eq!(c.space.finish(1, key), Ok(()));
    assert_eq!(word(&m.e[2]), 0);
}
#[test]
fn unbind_rebind_and_uncertain_invalidation() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = local(&m, &mut c);
    let mut hal = Hal(0, 0);
    assert_eq!(p.unbind(&mut c, 1, false), Err(BUSY));
    let key = p.unbind(&mut c, 1, true).unwrap();
    assert_eq!(c.space.finish(1, key), Err(AGAIN));
    p.retire_window(&mut c, 0, &mut hal).unwrap();
    assert_eq!(c.space.finish(1, key), Ok(()));
    assert_eq!(
        p.bind(&mut c, m.pages(0), Memory::input(0), 1),
        Ok((2, 4096))
    );
    assert_eq!(p.schedule(&mut c, 1, 0, 1, 1), Reply::error(STALE));
    let key = p.unbind(&mut c, 2, true).unwrap();
    hal.0 = INVALID;
    assert_eq!(p.retire_window(&mut c, 2, &mut hal), Err(-21));
    assert_eq!(c.space.finish(1, key), Err(-21));
    let revoke = c.space.revoke(1, 3).unwrap();
    hal.0 = 0;
    assert_eq!(p.retire_window(&mut c, 3, &mut hal), Err(-21));
    assert_eq!(c.space.finish(1, revoke), Err(AGAIN));
}
#[test]
fn concurrent_claims_are_exclusive_and_posts_accumulate() {
    extern crate std;
    let key = Identity::new(3, 1);
    std::thread::scope(|scope| {
        let runner = |id| {
            let mut cpu = Local::new(id, 1, id as u64 + 1);
            let claimed = cpu.attach(&key, 1, 1);
            for _ in 0..4096 {
                key.post().unwrap();
            }
            claimed
        };
        let a = scope.spawn(move || runner(0));
        let b = scope.spawn(move || runner(1));
        let mut answers = [a.join().unwrap(), b.join().unwrap()];
        answers.sort();
        assert_eq!(answers, [Ok(()), Err(BUSY)]);
    });
    assert_eq!(key.wakes.load(Acquire), 8192);
}
impl CpuBarrier for Hal {
    fn change(&mut self, _cpu: u32, epoch: u64, _online: bool) -> Result<()> {
        self.1 = epoch;
        if self.0 == 0 { Ok(()) } else { Err(self.0) }
    }
}
#[test]
fn cpu_control_seals_admission_and_never_retires_last_cpu() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let census = Online::new(1);
    let mut hal = Hal(AGAIN, 0);
    let mut p = local(&m, &mut c);
    let mut q = Local::offline(1, 102);
    assert_eq!(p.cpu_control(&mut c, 1, 2, &census), Err(BUSY));
    c.target = 2;
    assert_eq!(q.cpu_info(&c), Ok((1, 0)));
    let ticket = q.cpu_control(&mut c, 1, 1, &census).unwrap();
    assert_eq!(q.cpu_info(&c), Ok((1, 2)));
    assert_eq!(q.complete_control(&mut c, 0, &mut hal), Err(AGAIN));
    assert_eq!(c.space.finish_reply(1, ticket), Err(AGAIN));
    hal.0 = 0;
    q.complete_control(&mut c, 1, &mut hal).unwrap();
    assert_eq!(c.space.finish_reply(1, ticket), Ok(Reply(0, 2, 1)));
    assert_eq!(census.count(), 2);
    c.target = 1;
    let ticket = p.cpu_control(&mut c, 1, 2, &census).unwrap();
    assert_eq!(p.ready(&mut c, A, 1, 1), Err(BUSY));
    c.target = 2;
    assert_eq!(q.cpu_control(&mut c, 2, 2, &census), Err(BUSY));
    c.target = 1;
    p.complete_control(&mut c, 2, &mut hal).unwrap();
    assert_eq!(c.space.finish_reply(1, ticket), Ok(Reply(0, 2, 0)));
    assert_eq!(m.event(0), [1, 10, 0, 0, 0, 0, 2, 2]);
    assert_eq!(word(&m.e[3]), 2);
    assert_eq!(p.cpu_control(&mut c, 1, 1, &census), Err(STALE));
    let ticket = p.cpu_control(&mut c, 2, 1, &census).unwrap();
    hal.0 = INVALID;
    assert_eq!(p.complete_control(&mut c, 3, &mut hal), Err(-21));
    assert_eq!(c.space.finish_reply(1, ticket), Ok(Reply::error(-21)));
    assert_eq!(p.cpu_info(&c), Err(-21));
    assert_eq!(census.count(), 1);
}
#[test]
fn independent_reserve_before_and_after_window_no_double_charge() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = Local::new(0, 1, 101);
    p.attach(&m.keys[0], 1, 1).unwrap();
    c.admin = false;
    assert_eq!(p.reserve_entry(&mut c, R, 10, 100, 0), Err(DENIED));
    c.admin = true;
    let id = p.reserve_entry(&mut c, R, 10, 100, 0).unwrap();
    assert_eq!(p.reserve_entry(&mut c, R, 10, 100, 0), Err(BUSY));
    p.ready(&mut c, R, 1, 0).unwrap();
    let token = p.rescue(&mut c, 107, 0, 100).unwrap();
    p.finish(&mut c, token, Return::Preempt, 4).unwrap();
    let mut input = Memory::input(0);
    input[9] = 11;
    assert_eq!(p.bind(&mut c, m.pages(0), input, 4), Err(INVALID));
    p.bind(&mut c, m.pages(0), Memory::input(0), 4).unwrap();
    assert_eq!(p.unreserve(&mut c, id, true), Err(BUSY));
    assert_eq!(p.budget(&mut c, [90, 100, 1, 0], 4), Ok((2, 104)));
    assert_eq!(p.budget(&mut c, [1, 100, 1, 0], 4), Err(AGAIN));
    let drop = p.drop_budget(&mut c, 2).unwrap();
    p.poll(&mut c, 4).unwrap();
    c.space.finish(1, drop).unwrap();
    p.acknowledge(&mut c, 1, 1).unwrap();
    let key = p.unbind(&mut c, 1, true).unwrap();
    p.retire_window(&mut c, 4, &mut Hal(0, 0)).unwrap();
    c.space.finish(1, key).unwrap();
    let token = p.rescue(&mut c, 107, 5, 100).unwrap();
    assert_eq!(token.deadline, 11);
    assert_eq!(p.unreserve(&mut c, id, false), Err(BUSY));
    let key = p.unreserve(&mut c, id, true).unwrap();
    assert!(p.needs_recall(c.space, 6));
    assert_eq!(c.space.finish(1, key), Err(AGAIN));
    p.finish(&mut c, token, Return::Preempt, 7).unwrap();
    assert_eq!(p.rescue(&mut c, 107, 7, 100), Err(REVOKED));
    p.poll(&mut c, 7).unwrap();
    c.space.finish(1, key).unwrap();
    assert_eq!(p.reserve_entry(&mut c, R, 95, 100, 7), Err(AGAIN));
    assert!(p.reserve_entry(&mut c, R, 95, 100, 100).is_ok());
}
#[test]
fn revoked_run_lease_expiry_and_no_period_laundering() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = init(&m, &mut c);
    let mut exp = decision(A, 2, 1);
    exp[5] = 4;
    m.write(0, exp);
    m.write(1, decision(B, 2, 2));
    p.schedule(&mut c, 1, 0, 2, 0);
    let key = c.space.revoke(1, B).unwrap();
    assert_eq!(c.space.finish(1, key), Err(AGAIN));
    p.poll(&mut c, 4).unwrap();
    c.space.finish(1, key).unwrap();
    assert_eq!(m.event(3), [4, 4, 108, 4, 1, 0, 4, TIMEOUT as u64]);
    assert_eq!(m.event(4), [5, 4, 109, 4, 2, 0, 4, REVOKED as u64]);
    m.write(2, decision(A, 4, 1));
    assert_eq!(p.schedule(&mut c, 1, 2, 1, 4), Reply(STALE, 0, 2));
    m.write(2, decision(A, 4, 3));
    p.schedule(&mut c, 1, 2, 1, 4);
    let e = p.dispatch(&mut c, 4, 100).unwrap();
    p.finish(&mut c, e, Return::Preempt, 14).unwrap();
    let key = p.drop_budget(&mut c, 2).unwrap();
    p.poll(&mut c, 14).unwrap();
    c.space.finish(1, key).unwrap();
    assert_eq!(p.budget(&mut c, [81, 100, 1, 0], 14), Err(AGAIN));
    assert!(p.budget(&mut c, [80, 100, 1, 0], 14).is_ok());
}
#[test]
fn register_contract_and_coalesced_kick() {
    use crate::invoke::{ADMIN, INVOKE, NO_CALL, NO_METHOD, Request};
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = Local::new(0, 1, 101);
    for k in &m.keys {
        p.attach(k, 1, 1).unwrap()
    }
    let mut r = Request {
        number: 0,
        handle: 1,
        method: 0x410,
        args: [0; 4],
    };
    assert_eq!(p.invoke(&mut c, r, Input::None, 0), Reply::error(NO_CALL));
    r.number = INVOKE;
    r.method = 0x420;
    assert_eq!(p.invoke(&mut c, r, Input::None, 0), Reply::error(NO_METHOD));
    r.method = 0x418;
    r.args = [R, 0, 10, 100];
    assert_eq!(p.invoke(&mut c, r, Input::None, 0), Reply::error(DENIED));
    r.handle = ADMIN;
    assert_eq!(p.invoke(&mut c, r, Input::None, 0), Reply(0, 1, 0));
    r.handle = 1;
    r.method = 0x410;
    r.args = [0; 4];
    assert_eq!(
        p.invoke(&mut c, r, Input::Bind(m.pages(0), Memory::input(0)), 0),
        Reply(0, 1, 4096)
    );
    r.method = 0x411;
    r.args = [80, 100, 1, 0];
    assert_eq!(p.invoke(&mut c, r, Input::None, 0), Reply(0, 2, 100));
    p.ready(&mut c, A, 1, 0).unwrap();
    m.write(0, decision(A, 2, 1));
    r.method = 0x412;
    r.args = [1, 0, 1, 1];
    assert_eq!(p.invoke(&mut c, r, Input::None, 0), Reply::error(INVALID));
    r.args[3] = 0;
    assert_eq!(p.invoke(&mut c, r, Input::None, 0), Reply(0, 1, 1));
    let run = p.dispatch(&mut c, 0, 100).unwrap();
    p.finish(&mut c, run, Return::Block, 1).unwrap();
    let box0 = Inbox::new();
    assert_eq!(box0.post(&m.keys[1]), Ok(true));
    assert_eq!(box0.post(&m.keys[1]), Ok(false));
    assert_eq!(p.drain_inbox(&mut c, &box0, 1), Ok(false));
    assert_eq!(p.snapshot(108).unwrap().consumed, 2);
    r.method = 0x414;
    r.args = [2, 0, 0, 0];
    let Reply(-16, key, 0) = p.invoke(&mut c, r, Input::None, 1) else {
        panic!()
    };
    assert_eq!(c.space.finish(1, key), Err(AGAIN));
    p.poll(&mut c, 1).unwrap();
    c.space.finish(1, key).unwrap();
}
#[test]
fn first_subject_uses_the_same_period_and_debt_as_boot_budget() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = Local::new(0, 1, 101);
    p.attach(&m.keys[0], 1, 1).unwrap();
    let (mut boot, initial) = crate::budget::FirstBudget::new(0, 1_000_000_000, 10, 100).unwrap();
    let scale = crate::clock::ClockScale::new(1_000_000_000).unwrap();
    p.reserve_entry(&mut c, R, 10, 100, 0).unwrap();
    p.ready(&mut c, R, 1, 0).unwrap();
    let run = p.rescue(&mut c, 107, 0, 1000).unwrap();
    assert_eq!(run.deadline_ticks(scale), initial);
    let window = boot.preempt(37).unwrap();
    p.finish(&mut c, run, Return::Preempt, 37).unwrap();
    assert_eq!(p.rescue(&mut c, 107, window.ready - 1, 1000), Err(AGAIN));
    let run = p.rescue(&mut c, 107, window.ready, 1000).unwrap();
    assert_eq!(run.deadline_ticks(scale), window.expires);
}

#[test]
fn last_reserved_settlement_outlives_an_unrelated_period() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = init(&m, &mut c);
    let (short, _) = p.budget(&mut c, [5, 50, 1, 0], 0).unwrap();
    for i in 0..28 {
        let mut r = decision(A, 2 + i * 3, i + 1);
        r[4] = 1;
        m.write(i as usize, r);
        assert_eq!(p.schedule(&mut c, 1, i, 1, i), Reply(0, 1, i + 1));
        let token = p.dispatch(&mut c, i, 100).unwrap();
        p.finish(&mut c, token, Return::Preempt, i + 1).unwrap();
    }
    m.write(28, decision(B, 2, 29));
    assert_eq!(p.schedule(&mut c, 1, 28, 1, 28), Reply(0, 1, 29));
    assert_eq!(p.poll(&mut c, 50), Err(AGAIN));
    let e = p.dispatch(&mut c, 50, 99).unwrap();
    assert_eq!(e.decision, 29);
    p.finish(&mut c, e, Return::Stop, 53).unwrap();
    let ticket = p.drop_budget(&mut c, short).unwrap();
    p.poll(&mut c, 54).unwrap();
    c.space.finish(1, ticket).unwrap();
    assert_eq!(p.acknowledge(&mut c, 1, 16), Ok((16, 32)));
    assert_eq!(m.event(15), [32, 5, 109, 5, 29, 3, 53, 0]);
}
#[test]
fn isolated_event_alias_stays_frozen_while_external_recovery_runs() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = Local::new(0, 1, 101);
    p.attach(&m.keys[0], 1, 1).unwrap();
    p.reserve_entry(&mut c, R, 10, 100, 0).unwrap();
    p.bind(&mut c, m.pages(0), Memory::input(0), 0).unwrap();
    let key = p.unbind(&mut c, 1, true).unwrap();
    assert_eq!(p.retire_window(&mut c, 0, &mut Hal(INVALID, 0)), Err(-21));
    assert_eq!(c.space.finish(1, key), Err(-21));
    let prior = m.e.each_ref().map(word);
    p.ready(&mut c, R, 1, 1).unwrap();
    let run = p.rescue(&mut c, 107, 1, 99).unwrap();
    p.finish(&mut c, run, Return::Fault(19), 2).unwrap();
    assert_eq!(m.e.each_ref().map(word), prior);
    assert_eq!(p.snapshot(107).unwrap().state, State::Fault);
}

#[test]
fn unused_old_credits_cannot_pay_for_time_after_the_boundary() {
    let m = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let mut p = init(&m, &mut c);
    let mut first = decision(A, 2, 1);
    first[4] = 60;
    let mut second = decision(B, 2, 2);
    second[4] = 20;
    m.write(0, first);
    m.write(1, second);
    assert_eq!(p.schedule(&mut c, 1, 0, 2, 99), Reply(0, 2, 2));
    let e = p.dispatch(&mut c, 99, 200).unwrap();
    assert_eq!(e.deadline, 100);
    assert_eq!(p.finish(&mut c, e, Return::Stop, 119), Ok(20));
    p.poll(&mut c, 119).unwrap();
    // The second permit was returned in full before replenishment.
    assert_eq!(m.event(4), [5, 4, 109, 4, 2, 0, 119, TIMEOUT as u64]);
    assert_eq!(p.accounts[1].unwrap().free, 61);
    let e = p.rescue(&mut c, 107, 199, 300).unwrap();
    assert_eq!(e.deadline, 200);
    assert_eq!(p.finish(&mut c, e, Return::Preempt, 205), Ok(6));
    let e = p.rescue(&mut c, 107, 205, 300).unwrap();
    assert_eq!(e.deadline, 210);
}

#[test]
fn controller_transfer_requires_full_retirement_and_keeps_pending_authority() {
    let memory = Memory::new();
    let mut s = setup();
    let mut n = Notification::new(106);
    let mut c = context(&mut s, &mut n);
    let census = Online::new(2);
    let bound = local(&memory, &mut c);
    assert_eq!(bound.detached(), Err(BUSY));
    let mut target = Local::new(1, 2, 102);
    c.target = 2;
    assert_eq!(target.detached(), Ok((1, 2, true)));
    let ticket = target.cpu_control(&mut c, 2, 2, &census).unwrap();
    assert_eq!(target.detached(), Err(BUSY));
    let revoke = c.space.revoke(1, 2).unwrap();
    let mut barrier = Hal(AGAIN, 0);
    assert_eq!(target.complete_control(&mut c, 1, &mut barrier), Err(AGAIN));
    assert_eq!(barrier.1, 2);
    assert_eq!(c.space.finish_reply(1, revoke), Err(AGAIN));
    assert_eq!(c.space.finish_reply(1, ticket), Err(AGAIN));
    assert_eq!(target.dispatch(&mut c, 2, u64::MAX), Err(BUSY));
    barrier.0 = 0;
    target.complete_control(&mut c, 3, &mut barrier).unwrap();
    assert_eq!(target.detached(), Ok((1, 3, false)));
    assert_eq!(target.complete_control(&mut c, 4, &mut barrier), Err(STALE));
    assert_eq!(c.space.finish_reply(1, ticket), Ok(Reply(0, 3, 0)));
    assert_eq!(c.space.finish_reply(1, revoke), Ok(Reply(0, 0, 0)));
    assert!(target.cpu_control(&mut c, 3, 1, &census).is_err());
    assert_eq!(census.count(), 1);
}
