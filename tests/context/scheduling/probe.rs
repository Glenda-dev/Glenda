//! Disposable two-CPU GSC1 test. Both strategy and kernel execute in
//! supervisor mode. The timed workers run with user permissions.
use super::*;
use crate::{
    paging::{PAGE, USER},
    tasks::{Frame, Trap, run_on},
};
use core::sync::atomic::{AtomicU64, Ordering::*};
use glenda_core::{
    cspace::{AGAIN, BUSY, STALE, Space},
    invoke::{self, DENIED, INVOKE, Reply, Request},
    ipc::Notification,
    scheduling::{
        Context, Cpu, Destination, Execution, Handoff, Identity, Input, Pages, Receipt, Record,
        Retained, Retire, Return,
    },
};
use spin::Mutex;

type Local = Cpu<'static, 16, 4, 4>;
type Ctx<'a> = Context<'a, 32, 2>;
use crate::platform::INITIAL as FIRST;
static REVOKING: AtomicU64 = AtomicU64::new(0);
static GRANTS: [Once<(u64, u64, u64, u64)>; 2] = [const { Once::new() }; 2];
static DEST: [Once<Destination>; 2] = [const { Once::new() }; 2];
static PRIVATE: [Once<[u64; 4]>; 2] = [const { Once::new() }; 2];
static ROOT: AtomicU64 = AtomicU64::new(0);
static DATA: AtomicU64 = AtomicU64::new(0);
static GO: AtomicU64 = AtomicU64::new(0);
static READY: AtomicU64 = AtomicU64::new(0);
static PAIR: [Once<Record>; 2] = [const { Once::new() }; 2];
static RELEASE: AtomicU64 = AtomicU64::new(0);
static PROOF: AtomicU64 = AtomicU64::new(0);
static PTE: AtomicU64 = AtomicU64::new(0);
static FLUSH: AtomicU64 = AtomicU64::new(0);
static DONE: AtomicU64 = AtomicU64::new(0);
static PACKET: Mutex<Option<(Handoff<'static>, Frame)>> = Mutex::new(None);
static RESPONSE: Mutex<Option<Receipt>> = Mutex::new(None);
static MOVABLE: Identity = Identity::new(TASK, 1);
static LOCALS: [Identity; 2] = [Identity::new(LOCAL, 1), Identity::new(LOCAL + 1, 1)];
const PC: u64 = 0x100000;
const DATA_VA: u64 = 0x200000;
const POLICY: u64 = crate::platform::BASE + 0x6f00_0000;
const TASK: u64 = 0x11000;
const LOCAL: u64 = 0x12000;
const SCHED: u64 = 1 << 17;
const RUN: u64 = 1 << 14;
const F: u64 = 16 | 32 | 64 | 256;
const PERIOD: u64 = 60_000_000_000;
const ROUNDS: u64 = 4;

// Loop increments a register and publishes it to a separate aligned word.
// Each worker then reads the other worker’s publication into a register.
// No syscalls or voluntary yields occur during the timed interval.
#[cfg(target_arch = "x86_64")]
const CODE: (&[u8], usize, usize) = (
    &[
        0x48, 0xff, 0xc0, 0x48, 0x89, 0x07, 0x48, 0x8b, 0x0e, 0xeb, 0xf5,
    ],
    0,
    7,
);
#[cfg(target_arch = "aarch64")]
const CODE: (&[u8], usize, usize) = (
    &[
        0, 4, 0, 0x91, 0x20, 0, 0, 0xf9, 0xe6, 0, 0x40, 0xf9, 0xfd, 0xff, 0xff, 0x17,
    ],
    0,
    1,
);
#[cfg(target_arch = "riscv64")]
const CODE: (&[u8], usize, usize) = (
    &[
        0x13, 5, 0x15, 0, 0x23, 0xb0, 0xa5, 0, 0x83, 0x36, 6, 0, 0x6f, 0xf0, 0x5f, 0xff,
    ],
    10,
    11,
);
#[cfg(target_arch = "loongarch64")]
const CODE: (&[u8], usize, usize) = (
    &[
        0x84, 4, 0xc0, 2, 0xa4, 0, 0xc0, 0x29, 0xc7, 0, 0xc0, 0x28, 0xff, 0xf7, 0xff, 0x53,
    ],
    4,
    5,
);

fn policy(i: usize) -> u64 {
    POLICY + 2 * PAGE * i as u64
}
pub(super) fn init(t: &mut Tables) -> Result<(), &'static str> {
    PTE.store(t.reserve_alias_page(POLICY)?, Release);
    for i in 0..2 {
        let mut a = [0; 4];
        for j in 0..2 {
            let pa = t.allocate()?;
            let va = policy(i) + PAGE * j as u64;
            let flags = if j == 0 { 3 } else { 1 };
            t.map(t.root, va, pa, PAGE, flags, 0)?;
            assert_eq!(
                t.lookup(t.root, va).unwrap().0,
                machine::leaf(pa, flags, 0, false)
            );
            a[j] = pa;
            a[j + 2] = t.page_va(pa)?;
        }
        PRIVATE[i].call_once(|| a);
    }
    let root = t.private_root()?;
    let code = t.allocate()?;
    let data = t.allocate()?;
    let va = t.page_va(code)?;
    // SAFETY: Fresh exclusive page before publication.
    unsafe { core::ptr::copy_nonoverlapping(CODE.0.as_ptr(), va as *mut u8, CODE.0.len()) };
    machine::publish_code(va, CODE.0.len() as u64);
    t.map(root, PC, code, PAGE, USER | 5, 0)?;
    t.map(root, DATA_VA, data, PAGE, USER | 3, 0)?;
    DATA.store(t.page_va(data)?, Release);
    ROOT.store(root, Release);
    Ok(())
}

fn first(l: &Layout, h: u64, op: u64, args: [u64; 4]) -> Reply {
    // SAFETY: Only the initial stack calls this helper. The first subject's
    // resident RX.StartInfo contains the verified real invocation gateway.
    let entry = unsafe { ((l.boot.rx() + 376) as *const u64).read_volatile() };
    machine::invoke(entry, INVOKE, h, op, args)
}
fn grants(l: &Layout) {
    for (index, g) in l.boot.grants().enumerate().filter(|(_, g)| g.kind == 6) {
        let reply = first(l, invoke::ADMIN, 0x401, [index as u64, 1, 0, 0]);
        assert_eq!((reply.0, reply.1), (0, 1));
        // SAFETY: The current stack exclusively owns the published RX result
        // until the next first-subject invocation.
        let word = |i: u64| unsafe { ((l.boot.rx() + 1024 + i) as *const u64).read_volatile() };
        let h = word(48);
        assert_eq!(word(40), g.id);
        let cpu = l.boot.cpus().nth(g.id as usize).unwrap();
        assert_eq!(word(80), cpu.hwid);
        assert_eq!(
            first(l, h, 0x416, [2, 2, 0, 0]),
            Reply::error(invoke::UNSUPPORTED)
        );
        ROOT_HANDLES[g.id as usize].store(h, Release);
        let Reply(0, delegated, 0) = first(l, h, 3, [SCHED | 8, 0, 0, 0]) else {
            fail("scheduler derivation")
        };
        assert_eq!(
            first(l, delegated, 0x416, [1, 2, 0, 0]),
            Reply::error(DENIED)
        );
        let Reply(0, epoch, 1) = first(l, delegated, 0x417, [0; 4]) else {
            fail("scheduler epoch")
        };
        assert_eq!(epoch, if cpu.flags & 1 != 0 { 1 } else { 2 });
        let mut s = FIRST.lock();
        let view = s.lookup(delegated).unwrap();
        assert_eq!((view.ty, view.rights), (4, SCHED | 8));
        let lease = s.admit(delegated, SCHED).unwrap();
        GRANTS[g.id as usize].call_once(|| (view.oid, delegated, lease, epoch));
    }
}
fn words(va: u64) -> &'static [AtomicU64] {
    // SAFETY: An aligned CorePool page dedicated until shutdown. Event
    // writes use only its protected writable alias. No ordinary references.
    unsafe { core::slice::from_raw_parts(va as *const AtomicU64, (PAGE / 8) as usize) }
}
fn progress(i: usize) -> u64 {
    // SAFETY: Read an aligned, mapped marker updated by the active user loop.
    unsafe { ((DATA.load(Acquire) + 8 * i as u64) as *const u64).read_volatile() }
}
// (address register for peer word, last value actually read by user code)
#[cfg(target_arch = "x86_64")]
const PEER: (usize, usize) = (6, 1);
#[cfg(target_arch = "aarch64")]
const PEER: (usize, usize) = (7, 6);
#[cfg(target_arch = "riscv64")]
const PEER: (usize, usize) = (12, 13);
#[cfg(target_arch = "loongarch64")]
const PEER: (usize, usize) = (6, 7);
fn frame(slot: usize) -> Frame {
    let mut f = Frame::new(PC, DATA_VA + PAGE);
    f.regs[CODE.2] = DATA_VA + 8 * slot as u64;
    f.regs[PEER.0] = DATA_VA + if slot == 0 { 0 } else { 8 * (3 - slot) as u64 };
    f.tls = 0x3210 + slot as u64 * 16;
    #[cfg(target_arch = "riscv64")]
    {
        f.regs[4] = f.tls;
        f.fp[0] = f.tls;
    }
    #[cfg(target_arch = "loongarch64")]
    {
        f.regs[2] = f.tls;
        f.fp[0][0] = f.tls;
        f.lasx = 2;
    }
    #[cfg(target_arch = "aarch64")]
    {
        f.fp[0] = [f.tls, f.tls + 1];
    }
    #[cfg(target_arch = "x86_64")]
    {
        f.gs = f.tls + 16;
        f.xstate.0[64] = 6;
        f.xstate.0[20] = f.tls;
        f.xstate.0[72] = f.tls + 1;
    }
    f
}
fn now(l: &Layout) -> u64 {
    l.boot.now_ns(machine::ticks())
}
fn call(p: &mut Local, c: &mut Ctx, l: &Layout, method: u64, args: [u64; 4]) -> Reply {
    let r = Request {
        number: INVOKE,
        handle: c.target,
        method,
        args,
    };
    p.invoke(c, r, Input::None, now(l))
}
fn setup(i: usize, l: &Layout, s: &mut Space<32>, n: &mut Notification<2>) -> Local {
    let id = i as u64;
    let [dec, event, d, e] = *PRIVATE[i].get().unwrap();
    let own = GRANTS[i].get().unwrap().0;
    let peer = GRANTS[1 - i].get().unwrap().0;
    // Detached test mirrors the pinned grants. Only the owner has REV.
    for (h, oid, ty, rights) in [
        (1, own, 4, SCHED | 8),
        (2, peer, 4, SCHED),
        (3, dec, 2, F),
        (4, event, 2, F),
        (5, 0x13000, 3, 256),
        (6, 0x14000 + id, 7, 12288),
        (7, TASK, 5, RUN),
        (8, LOCAL + id, 5, RUN),
        (9, invoke::SPACE, 4, 1),
    ] {
        s.install(h, oid, ty, rights, false).unwrap();
    }
    let epoch = GRANTS[i].get().unwrap().3;
    let mut p = Local::new(i as u32, epoch, own);
    p.attach(&LOCALS[i], 1, 1).unwrap();
    if i == 0 {
        p.attach(&MOVABLE, 1, 1).unwrap()
    }
    let c = &mut context(s, n);
    c.target = 2;
    assert_eq!(call(&mut p, c, l, 0x417, [0; 4]), Reply::error(DENIED));
    c.target = 9;
    assert_eq!(call(&mut p, c, l, 0x417, [0; 4]), Reply::error(DENIED));
    c.target = 1;
    let va = policy(i);
    let pages = Pages {
        decision: words(d),
        events: words(e),
        frames: [dec, event],
        address: 0x13000,
        va: [va, va + PAGE],
        granule: PAGE,
    };
    let args = [3, 4, 5, va, va + PAGE, 4, 6, 8, 8, 10_000_000, PERIOD, 0];
    let r = Request {
        number: INVOKE,
        handle: 1,
        method: 0x410,
        args: [0; 4],
    };
    assert_eq!(
        p.invoke(c, r, Input::Bind(pages, args), now(l)),
        Reply(0, 1, PAGE)
    );
    let event = words(va + PAGE);
    assert_eq!(
        event[0].load(Acquire),
        u64::from_le_bytes(*b"GSC1\x01\0\0\0")
    );
    assert_eq!(event[1].load(Acquire), (4 << 32) | id);
    assert_eq!(event[3].load(Acquire), epoch);
    assert_eq!(
        call(&mut p, c, l, 0x411, [40_000_000_000, PERIOD, 1, 0]).1,
        2
    );
    p.ready(c, 8, 1, now(l)).unwrap();
    if i == 0 {
        p.ready(c, 7, 1, now(l)).unwrap();
    }
    DEST[i].call_once(|| p.destination());
    p
}
fn context<'a>(s: &'a mut Space<32>, n: &'a mut Notification<2>) -> Ctx<'a> {
    Context {
        space: s,
        notification: n,
        target: 1,
        subject: 1,
        allowed: 8,
        boot_root: true,
        admin: false,
    }
}

fn interval(
    i: usize,
    l: &Layout,
    f: &mut Frame,
    slot: usize,
    token: Execution,
    turn: u64,
    ipi: bool,
) -> u64 {
    let root = ROOT.load(Acquire);
    let before = progress(slot);
    assert!(f.regs[CODE.1].wrapping_sub(before) <= 1);
    let kicks = kick_counts(i).1;
    #[cfg(target_arch = "riscv64")]
    super::rv::enter(root);
    #[cfg(target_arch = "loongarch64")]
    machine::publish_user(root);
    #[cfg(target_arch = "aarch64")]
    super::arm::prepare(l);
    let target = token.deadline_ticks(l.boot.clock_scale());
    machine::arm_timer(target).unwrap();
    if ipi {
        GO.store(turn + 1, Release)
    }
    // SAFETY: The accepted GSC1 execution owns this frame and the private
    // mapping. The previous CPU retired its root before releasing the packet.
    let trap = unsafe { run_on(i, f, root) };
    machine::stop_timer().unwrap();
    #[cfg(target_arch = "x86_64")]
    machine::retire_boot_irq().unwrap();
    #[cfg(target_arch = "riscv64")]
    super::rv::leave(l.root);
    #[cfg(target_arch = "aarch64")]
    super::arm::retire(l);
    #[cfg(target_arch = "loongarch64")]
    machine::retire_user(l.root, l.low);
    assert!(matches!(trap, Trap::Timer));
    assert_eq!(machine::root(), l.root);
    assert_eq!(kick_counts(i).1, kicks + u64::from(ipi));
    assert!((PC..PC + CODE.0.len() as u64).contains(&f.pc));
    let after = progress(slot);
    assert!(after > before && f.regs[CODE.1].wrapping_sub(after) <= 1);
    assert_eq!(f.regs[CODE.2], DATA_VA + 8 * slot as u64);
    assert_eq!(f.tls, 0x3210 + slot as u64 * 16);
    #[cfg(target_arch = "x86_64")]
    assert_eq!(
        (f.gs, f.xstate.0[20], f.xstate.0[72]),
        (f.tls + 16, f.tls, f.tls + 1)
    );
    #[cfg(target_arch = "aarch64")]
    assert_eq!(f.fp[0], [f.tls, f.tls + 1]);
    #[cfg(target_arch = "riscv64")]
    assert_eq!(f.fp[0], f.tls);
    #[cfg(target_arch = "loongarch64")]
    assert_eq!(f.fp[0][0], f.tls);
    after
}

fn execute(
    i: usize,
    l: &Layout,
    p: &mut Local,
    c: &mut Ctx,
    f: &mut Frame,
    slot: usize,
    turn: u64,
    ipi: bool,
) -> Execution {
    let oid = if slot == 0 { TASK } else { LOCAL + i as u64 };
    let seq = p.snapshot(oid).unwrap().seq;
    let dec = words(policy(i));
    let ev = words(policy(i) + PAGE);
    let first = ev[8].load(Acquire);
    let id = 1 + first;
    let start = 32 + (first as usize & 15) * 8;
    let ns = if turn == ROUNDS {
        100_000_000
    } else if ipi {
        2_000_000_000
    } else {
        5_000_000
    };
    let input = [
        if slot == 0 { 7 } else { 8 },
        seq,
        ev[3].load(Acquire),
        2,
        ns,
        now(l) + 5_000_000_000,
        id,
        0,
    ];
    for (j, value) in input.into_iter().enumerate() {
        dec[start + j].store(value, Release)
    }
    dec[start + 2].store(input[2] ^ 3, Release);
    assert_eq!(
        call(p, c, l, 0x412, [1, first, 1, 0]),
        Reply(STALE, 0, first)
    );
    assert_eq!(ev[8].load(Acquire), first);
    dec[start + 2].store(input[2], Release);
    let r = call(p, c, l, 0x412, [1, first, 1, 0]);
    assert_eq!(r, Reply(0, 1, id));
    assert_eq!(ev[8].load(Acquire), id);
    for x in &dec[start..start + 8] {
        x.store(0, Release)
    }
    let token = p.dispatch(c, now(l), u64::MAX).unwrap();
    assert_eq!((token.oid, token.decision, token.cpu), (oid, id, i as u32));
    assert_eq!(p.dispatch(c, now(l), u64::MAX), Err(BUSY));
    assert_eq!(
        p.finish(
            c,
            Execution {
                cpu: 1 - i as u32,
                ..token
            },
            Return::Exit(1),
            now(l)
        ),
        Err(STALE)
    );
    let value = interval(i, l, f, slot, token, turn, ipi);
    let end = now(l);
    let stop = if slot == 0 {
        ipi && turn + 1 == ROUNDS
    } else {
        turn < ROUNDS && turn + 2 >= ROUNDS
    };
    let spent = p
        .finish(
            c,
            token,
            if stop { Return::Stop } else { Return::Preempt },
            end,
        )
        .unwrap();
    assert_eq!(spent, end - token.started);
    assert!(spent > 0);
    assert_eq!(p.finish(c, token, Return::Preempt, end), Err(STALE));
    let tail = ev[16].load(Acquire);
    let event: Record =
        core::array::from_fn(|j| ev[32 + 8 * ((tail as usize - 1) & 15) + j].load(Acquire));
    assert_eq!(
        event,
        [
            tail,
            if stop { 5 } else { 3 },
            oid,
            token.seq + 1,
            id,
            spent,
            end,
            0
        ]
    );
    assert_eq!(c.notification.peek(c.space, 6).unwrap().1, 8);
    assert_eq!(call(p, c, l, 0x413, [1, tail, 0, 0]), Reply(0, tail, tail));
    assert_eq!(ev[24].load(Acquire), tail);
    if turn == ROUNDS {
        let seen = f.regs[PEER.1];
        assert!(seen > 0);
        PAIR[i].call_once(|| {
            [
                token.started,
                end,
                spent,
                value,
                seen,
                token.seq + 1,
                id,
                tail,
            ]
        });
        return token;
    }
    log(format_args!(
        "GLENDA:GSC_RUN cpu={i} turn={turn} oid={oid} decision={id} seq={} tail={tail} start={} end={end} spent={spent} progress={value} ipi={}",
        token.seq + 1,
        token.started,
        u8::from(ipi)
    ));
    token
}

struct Drain;
impl Retire for Drain {
    fn retire(&mut self, cpu: u32, epoch: u64, r: &Retained<'_>) -> Result<(), i64> {
        if FLUSH.load(Acquire) < 4 {
            return Err(AGAIN);
        }
        assert_eq!(r.events[2].load(Acquire), epoch);
        assert_eq!(r.events[1].load(Acquire) as u32, cpu);
        assert_eq!(r.events[16].load(Acquire), r.events[24].load(Acquire));
        assert_eq!(r.unpublished().count(), 0);
        assert!(r.latest.iter().all(Option::is_none));
        assert!(
            words(PTE.load(Acquire))[..4]
                .iter()
                .all(|v| v.load(Acquire) == 0)
        );
        Ok(())
    }
}
pub(super) fn run(i: usize, l: &Layout) {
    assert_eq!(l.boot.cpu_count(), 2);
    let primary = l.boot.cpus().nth(i).unwrap().flags & 1 != 0;
    if primary {
        machine::disable_preemption();
        machine::stop_timer().unwrap();
        #[cfg(target_arch = "x86_64")]
        machine::retire_boot_irq().unwrap();
        grants(l);
        READY.store(1, Release);
    } else {
        #[cfg(target_arch = "aarch64")]
        super::arm::initialize(l, l.boot.cpus().nth(i).unwrap().hwid);
        #[cfg(target_arch = "x86_64")]
        machine::init_user_cpu(i, &l.boot).unwrap();
        #[cfg(target_arch = "riscv64")]
        super::rv::initialize(i, l).unwrap();
        #[cfg(target_arch = "loongarch64")]
        super::la::initialize(l).unwrap();
        while READY.load(Acquire) == 0 {
            core::hint::spin_loop()
        }
    }
    online(i).unwrap();
    let mut s = Space::new(1);
    let mut n = Notification::new(0x14000 + i as u64);
    let mut p = setup(i, l, &mut s, &mut n);
    let c = &mut context(&mut s, &mut n);
    let mut mine = frame(i + 1);
    let mut carried = (i == 0).then(|| frame(0));
    let mut previous = None;
    READY.fetch_add(1, AcqRel);
    while READY.load(Acquire) < 3 {
        core::hint::spin_loop()
    }
    // Both grants run independently before either CPU may hand off a frame.
    assert_eq!((mine.regs[PEER.1], progress(i + 1)), (0, 0));
    execute(i, l, &mut p, c, &mut mine, i + 1, ROUNDS, false);
    while PAIR[1 - i].get().is_none() {
        core::hint::spin_loop()
    }
    if i == 0 {
        let a = PAIR[0].get().unwrap();
        let b = PAIR[1].get().unwrap();
        assert!(a[0].max(b[0]) < a[1].min(b[1]));
        assert!(a[4] <= b[3] && b[4] <= a[3]);
        for (j, r) in PAIR.iter().enumerate() {
            let [start, end, spent, value, seen, seq, id, tail] = *r.get().unwrap();
            log(format_args!(
                "GLENDA:GSC_PAIR cpu={j} start={start} end={end} spent={spent} progress={value} peer={seen} seq={seq} decision={id} tail={tail}"
            ));
        }
        RELEASE.store(1, Release);
    }
    while RELEASE.load(Acquire) == 0 {
        core::hint::spin_loop()
    }
    for turn in 0..ROUNDS {
        let actor = (turn % 2) as usize;
        if i == actor {
            if turn > 0 {
                let (h, frame) = loop {
                    if let Some(v) = PACKET.lock().take() {
                        break v;
                    }
                    core::hint::spin_loop()
                };
                let proof = p.accept(c, h, now(l)).ok().unwrap();
                assert_eq!(p.snapshot(TASK).unwrap().wakes, turn);
                carried = Some(frame);
                *RESPONSE.lock() = Some(proof);
                while PROOF.load(Acquire) != turn {
                    core::hint::spin_loop()
                }
            }
            let f = carried.as_mut().unwrap();
            if let Some(e) = previous {
                assert_eq!(p.finish(c, e, Return::Preempt, now(l)), Err(STALE));
            }
            execute(i, l, &mut p, c, f, 0, turn, false);
            execute(i, l, &mut p, c, &mut mine, i + 1, turn, false);
            let e = execute(i, l, &mut p, c, f, 0, turn, true);
            previous = Some(e);
            if turn + 1 < ROUNDS {
                let seq = p.snapshot(TASK).unwrap().seq;
                let h = p
                    .export(c, 7, seq, 2, *DEST[1 - i].get().unwrap(), now(l))
                    .unwrap();
                let ticket = h.ticket();
                assert_eq!(c.space.finish_reply(1, ticket), Err(AGAIN));
                assert_eq!(p.finish(c, e, Return::Preempt, now(l)), Err(STALE));
                assert_eq!(MOVABLE.post(), Ok(turn + 1));
                *PACKET.lock() = Some((h, carried.take().unwrap()));
                let proof = loop {
                    if let Some(v) = RESPONSE.lock().take() {
                        break v;
                    }
                    core::hint::spin_loop()
                };
                p.confirm(c, proof).unwrap();
                let reply = c.space.finish_reply(1, ticket).unwrap();
                assert_eq!(reply, Reply(0, seq + 2, (1 - i) as u64));
                assert_eq!(p.snapshot(TASK), Err(DENIED));
                log(format_args!(
                    "GLENDA:GSC_MOVE from={i} to={} ticket={ticket} seq={} wakes={}",
                    1 - i,
                    reply.1,
                    turn + 1
                ));
                PROOF.store(turn + 1, Release);
            }
        } else {
            while GO.load(Acquire) != turn + 1 {
                core::hint::spin_loop()
            }
            let old = progress(0);
            while progress(0) == old {
                core::hint::spin_loop()
            }
            kick(actor).unwrap();
        }
    }
    DONE.fetch_add(1, AcqRel);
    while DONE.load(Acquire) < 2 {
        core::hint::spin_loop()
    }
    let tail = words(policy(i) + PAGE)[16].load(Acquire);
    assert_eq!(
        call(&mut p, c, l, 0x413, [1, tail, 0, 0]),
        Reply(0, tail, tail)
    );
    let mut tickets = [0; 2];
    if primary {
        for (j, grant) in GRANTS.iter().enumerate() {
            let h = grant.get().unwrap().1;
            let Reply(-16, key, 0) = first(l, h, 5, [0; 4]) else {
                fail("scheduler revocation")
            };
            assert_eq!(
                first(l, invoke::SELF, 0x502, [key, 0, 0, 0]),
                Reply::error(AGAIN)
            );
            assert_eq!(
                first(l, h, 0x417, [0; 4]),
                Reply::error(glenda_core::cspace::REVOKED)
            );
            tickets[j] = key;
        }
        REVOKING.store(1, Release);
    }
    while REVOKING.load(Acquire) == 0 {
        core::hint::spin_loop()
    }
    let revoke = c.space.revoke(1, 1).unwrap();
    assert_eq!(c.space.finish(1, revoke), Err(AGAIN));
    assert!(call(&mut p, c, l, 0x412, [1, 7, 1, 0]).0 < 0);
    assert_eq!(p.retire_window(c, now(l), &mut Drain), Err(AGAIN));
    assert_eq!(c.space.finish(1, revoke), Err(AGAIN));
    // No CPU executes the policy or either user root past the DONE barrier.
    // Break each supervisor alias, then invalidate all four on both CPUs.
    for entry in &words(PTE.load(Acquire))[i * 2..i * 2 + 2] {
        assert_ne!(entry.swap(0, AcqRel), 0);
    }
    FLUSH.fetch_add(1, AcqRel);
    while FLUSH.load(Acquire) < 2 {
        core::hint::spin_loop()
    }
    for j in 0..4 {
        machine::invalidate_alias(POLICY + j * PAGE)
    }
    FLUSH.fetch_add(1, AcqRel);
    while FLUSH.load(Acquire) < 4 {
        core::hint::spin_loop()
    }
    p.retire_window(c, now(l), &mut Drain).unwrap();
    assert_eq!(words(PRIVATE[i].get().unwrap()[3])[2].load(Acquire), 0);
    c.space.finish(1, revoke).unwrap();
    if primary {
        offline(i).unwrap();
    }
    DONE.fetch_add(1, AcqRel);
    while DONE.load(Acquire) < 4 {
        core::hint::spin_loop()
    }
    if primary {
        for (j, grant) in GRANTS.iter().enumerate() {
            let (oid, h, lease, epoch) = *grant.get().unwrap();
            FIRST.lock().complete(lease).unwrap();
            assert_eq!(
                first(l, invoke::SELF, 0x502, [tickets[j], 0, 0, 0]),
                Reply(0, 0, 0)
            );
            assert_eq!(
                first(l, invoke::SELF, 0x502, [tickets[j], 0, 0, 0]),
                Reply::error(STALE)
            );
            assert!(FIRST.lock().lookup(h).is_err());
            let a = PRIVATE[j].get().unwrap();
            log(format_args!(
                "GLENDA:GSC_GRANT cpu={j} sched={oid} delegated={h} epoch={epoch} dec={} event={} revoke=drained",
                a[0], a[1]
            ));
        }
        log(format_args!(
            "GLENDA:GSC1 root=ok tls=ok fp=ok replay=denied"
        ));

        manage(1 - i, l);
    } else {
        peer(i, l, p);
    }
}

// The retired scheduler itself moves into the control endpoint. The
// launch controller owns the only sender and there are no IRQ routes,
// resident jobs, persistent page-table readers, or live user roots here.
use super::scheduler::control::Controller;
use glenda_core::scheduling::{CpuBarrier, Online};
static CONTROL: Once<Controller<16, 4, 4>> = Once::new();
static CENSUS: Online = Online::new(2);
static ROOT_HANDLES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static STAGE: AtomicU64 = AtomicU64::new(0);
static RELEASE_JOB: AtomicU64 = AtomicU64::new(0);
static INVALIDATE: AtomicU64 = AtomicU64::new(0);
static DRAINED: AtomicU64 = AtomicU64::new(0);
static TIMER: AtomicU64 = AtomicU64::new(0);
fn until(l: &Layout, mut done: impl FnMut() -> bool) {
    let start = machine::ticks();
    while !done() {
        if machine::ticks().wrapping_sub(start) > l.boot.clock_hz() * 5 {
            fail("CPU control timeout")
        }
        core::hint::spin_loop()
    }
}
fn receive(i: usize, l: &Layout, expected: u64) {
    until(l, || {
        let seen = kick_counts(i).0;
        if seen == expected {
            return true;
        }
        assert!(seen < expected);
        idle(i, machine::ticks() + l.boot.clock_hz() / 100).unwrap();
        false
    });
}
struct Barrier<'a> {
    l: &'a Layout,
    i: usize,
    kicks: u64,
}
impl CpuBarrier for Barrier<'_> {
    fn change(&mut self, cpu: u32, epoch: u64, on: bool) -> Result<(), i64> {
        let (l, i) = (self.l, self.i);
        assert_eq!(cpu as usize, i);
        assert_eq!(machine::root(), l.root);
        assert_eq!(epoch, if on { 3 } else { 2 });
        STAGE.store(epoch, Release);
        if RELEASE_JOB.load(Acquire) != epoch {
            return Err(AGAIN);
        }
        if !on {
            // One real, pre-closure kick protects two pending invalidations.
            receive(i, l, self.kicks + 1);
            let mask = INVALIDATE.swap(0, AcqRel);
            assert_eq!(mask, 3);
            for j in 0..2 {
                if mask & (1 << j) != 0 {
                    machine::invalidate_alias(policy(i) + j * PAGE);
                    DRAINED.fetch_add(1, Release);
                }
            }
            assert_eq!(INVALIDATE.load(Acquire), 0);
            offline(i).unwrap();
            machine::stop_timer().unwrap();
            #[cfg(target_arch = "x86_64")]
            {
                machine::retire_boot_irq().unwrap();
                machine::retire_user(l.root, 0);
            }
            #[cfg(target_arch = "loongarch64")]
            {
                super::la::stop(l).unwrap();
                machine::invalidate_alias(policy(i));
            }
            #[cfg(target_arch = "riscv64")]
            {
                super::rv::retired().unwrap();
                super::rv::leave(l.root);
            }
            #[cfg(target_arch = "aarch64")]
            {
                super::arm::retire(l);
                assert!(!machine::local_irq_pending());
                // SAFETY: On this PE, EL1, the permanent kernel root is
                // installed, interrupts are masked and no user ASID is live.
                unsafe {
                    core::arch::asm!(
                        "dsb ishst",
                        "tlbi vmalle1",
                        "dsb ish",
                        "isb",
                        options(nostack)
                    )
                }
            }
        } else {
            #[cfg(target_arch = "x86_64")]
            machine::init_user_cpu(i, &l.boot).unwrap();
            #[cfg(target_arch = "loongarch64")]
            super::la::initialize(l).unwrap();
            #[cfg(target_arch = "riscv64")]
            super::rv::initialize(i, l).unwrap();
            #[cfg(target_arch = "aarch64")]
            super::arm::initialize(l, l.boot.cpus().nth(i).unwrap().hwid);
            let start = machine::ticks();
            let deadline = start + l.boot.clock_hz() / 500;
            machine::arm_timer(deadline).unwrap();
            machine::wait_until_timer(deadline).unwrap();
            machine::stop_timer().unwrap();
            #[cfg(target_arch = "x86_64")]
            machine::retire_boot_irq().unwrap();
            let end = machine::ticks();
            assert!(end >= deadline);
            TIMER.store(end - start, Release);
            online(i).unwrap();
        }
        assert_eq!(machine::root(), l.root);
        Ok(())
    }
}
fn peer(i: usize, l: &Layout, p: Local) {
    assert_eq!(p.detached(), Ok((i as u32, 2, true)));
    let ctl = CONTROL.call_once(|| Controller::new(p, &CENSUS).unwrap());
    assert!(matches!(ctl.register(1 - i), Err(DENIED)));
    let mut w = ctl.register(i).unwrap();
    assert!(matches!(ctl.register(i), Err(BUSY)));
    let mut hal = Barrier {
        l,
        i,
        kicks: kick_counts(i).0,
    };
    STAGE.store(1, Release);
    for _ in 0..2 {
        until(l, || w.progress(&l.boot, &mut hal).unwrap());
    }
    receive(i, l, hal.kicks + 2);
    offline(i).unwrap();
    drop(w);
    STAGE.store(4, Release);
}
fn manage(i: usize, l: &Layout) {
    until(l, || STAGE.load(Acquire) == 1);
    let h = ROOT_HANDLES[i].load(Acquire);
    let info = || first(l, h, 0x417, [0; 4]);
    let request = |e, a| first(l, h, 0x416, [e, a, 0, 0]);
    assert_eq!(info(), Reply(0, 2, 1));
    let kicks = kick_counts(i).0;
    INVALIDATE.store(3, Release);
    kick(i).unwrap();
    let mut tickets = [0; 2];
    for (k, (e, action)) in [(2, 2), (3, 1)].into_iter().enumerate() {
        let Reply(-16, ticket, 0) = request(e, action) else {
            fail("CPU ticket")
        };
        tickets[k] = ticket;
        let finish = || first(l, invoke::SELF, 0x502, [ticket, 0, 0, 0]);
        until(l, || STAGE.load(Acquire) == e);
        assert_eq!(info(), Reply(0, e, 2));
        assert_eq!(request(e, action), Reply::error(BUSY));
        assert_eq!(finish(), Reply::error(AGAIN));
        assert_eq!(CENSUS.count(), 1);
        RELEASE_JOB.store(e, Release);
        until(l, || {
            let r = finish();
            if r == Reply::error(AGAIN) {
                return false;
            }
            assert_eq!(r, Reply(0, e + 1, 2 - action));
            true
        });
        assert_eq!(finish(), Reply::error(STALE));
        assert_eq!(info(), Reply(0, e + 1, 2 - action));
        assert_eq!(request(e, 3 - action), Reply::error(STALE));
        assert_eq!(CENSUS.count(), 3 - action);
        if action == 2 {
            assert!(kick(i).is_err());
            assert_eq!(kick_counts(i).0, kicks + 1);
            assert_eq!(DRAINED.load(Acquire), 2);
        }
    }
    assert_ne!(tickets[0], tickets[1]);
    assert_eq!(request(2, 2), Reply::error(STALE));
    kick(i).unwrap();
    until(l, || STAGE.load(Acquire) == 4);
    assert_eq!(request(4, 2), Reply::error(invoke::UNSUPPORTED));
    let ipis = kick_counts(i).0 - kicks;
    assert_eq!(ipis, 2);
    log(format_args!(
        "GLENDA:CPU_CYCLE cpu={i} off={} on={} epoch={} drained={} timer_ticks={} ipis={ipis} offline_kick=denied stale=denied",
        tickets[0],
        tickets[1],
        info().1,
        DRAINED.load(Acquire),
        TIMER.load(Acquire)
    ));
}
