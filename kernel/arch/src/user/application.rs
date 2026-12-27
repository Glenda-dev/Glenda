//! Native application execution. The supervisor owns the authenticated
//! process, its page ledger and its per-thread channel. The signed Go
//! adapter implements the B2 broker. No Linux system call table is entered.
use super::*;
use crate::{
    paging::BIG,
    startup::{Ram, Service},
};
use glenda_core::ipc::native::{DATA_RECEIVE_HANDLE, SEND_HANDLE};
use glenda_module::{Approval, product::Root, program::Program};

mod access;
mod context;
mod go_smp;
mod launch;
mod managed;
mod memory;
mod objects;
mod policy;
mod process;
mod resident;
mod threads;
use crate::tasks::{Frame, Trap};
use memory::Address;

const GNA: u64 = 0x50000;
const SP: u64 = 0x3800000;
const INITIAL_TP: u64 = SP + 0x10000;
const HEAP: u64 = 0x4000000;
const HEAP_BYTES: u64 = 16 << 20;
// The signed node uses a private sbrk arena beyond the RNIC. It does
// not allocate Unix mappings. Client heaps remain separately bounded.
const NODE_HEAP_BYTES: u64 = 64 << 20;
const RNIC: u64 = 0x5c00000;
const MAP_BASE: u64 = 0x6000000;
const BINDING: u64 = RX + 8 * PAGE;
type Result<T> = core::result::Result<T, &'static str>;

const fn errno(code: i64) -> u64 {
    (-code) as u64
}
fn read(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
struct Process {
    boot: &'static BootInfo<'static>,
    root: Root<'static>,
    service: Service,
    providers: bool,
    go_runtime: bool,
    go_smp: bool,
    go_cluster_smp: bool,
    policy: policy::Policy,
}

struct Endpoint {
    mapping: Mapping,
    pair: Pair<'static>,
}
// A sibling thread can observe the caller's read-only RX while the
// syscall is running. Never give the dispatcher a Rust borrow into RX.
// The two-space diagnostic pair in user.rs runs serially.
struct Sender<'a> {
    mapping: &'a Mapping,
    control: Option<Aligned<1024>>,
}
impl Window for Sender<'_> {
    fn sqe(&self, slot: usize) -> Record {
        self.mapping.sqe(slot)
    }
    fn input(&self) -> Control {
        self.mapping.input()
    }
    fn output(&mut self) -> &mut Control {
        // BootInfo::invoke requests scratch even for methods without
        // output. Only a produced GIC1 record may touch RX.Control.
        &mut self.control.get_or_insert_with(|| Aligned([0; 1024])).0
    }
}

impl Mapping {
    fn submit(&self, app: &Process, pair: &mut Pair<'_>, req: Request, now: u64) -> Reply {
        fence(Ordering::Acquire);
        let mut sender = Sender {
            mapping: self,
            control: None,
        };
        let result = pair.invoke(app.boot, UserRole::Sender, req, now, &mut sender);
        if let Some(control) = sender.control.as_ref()
            && result.0 == 0
            && control.0.starts_with(b"GIC1")
        {
            // SAFETY: Under the same gate and pin. Publish Control before
            // the release stores to the RX cursors in Mapping::publish.
            unsafe {
                crate::usercopy::fragment(control.0.as_ptr(), (self.rx + 1024) as *mut u8, 1024);
            }
        }
        result
    }
}

struct Inbox(Control);
impl Window for Inbox {
    fn sqe(&self, _slot: usize) -> Record {
        [0; 128]
    }
    fn input(&self) -> Control {
        self.0
    }
    fn output(&mut self) -> &mut Control {
        &mut self.0
    }
}

static PROCESS: Once<Process> = Once::new();
static EXIT: AtomicU64 = AtomicU64::new(u64::MAX);
static OPERATIONS: AtomicU64 = AtomicU64::new(0);

fn load(root: Root<'static>, path: &[u8]) -> Result<&'static [u8]> {
    let fat = root.get(path)?;
    if fat.get(6) != Some(&4) {
        return Err("native root requires four ISA slices");
    }
    glenda_module::select_elf(fat, machine::MACHINE, matches!(path, b"init" | b"bin/work"))
}

pub(crate) fn launch(
    boot: &'static BootInfo<'static>,
    approval: &Approval<'_>,
    root: Root<'static>,
    service: Service,
    mut ram: Ram,
    mut tables: Tables,
) -> Result<()> {
    let providers = match root.get(b"etc/glenda/services") {
        Ok(b"unix-v1\n" | b"cluster-v1\n") => true,
        Ok(_) => return Err("unknown native provider profile"),
        Err(_) => false,
    };
    if providers != approval.contains("unix-files") {
        return Err("native root and services mismatch");
    }
    let runtime = root.get(b"etc/glenda/runtime");
    let go_smp = root.go_smp()?;
    let go_runtime = match runtime {
        Ok(_) if go_smp => true,
        Ok(b"go-v1\n") => true,
        Ok(b"musl-static-v1\n") if root.get(b"etc/glenda/services") == Ok(b"unix-v1\n") => false,
        Ok(_) => return Err("unknown native runtime"),
        Err(_) => false,
    };
    let cluster = root.get(b"etc/glenda/services") == Ok(b"cluster-v1\n");
    if cluster != approval.contains("virtio-blk") || cluster && !go_runtime {
        return Err("cluster provider authority");
    }
    let policy = policy::Policy::load(root)?;
    if policy.identity_endpoint && (!providers || go_runtime) {
        return Err("identity provider unavailable");
    }
    if providers {
        resident::setup(boot, approval, root, &mut ram, &mut tables)?;
    }
    managed::persona::reserve(boot, root, &mut ram, &mut tables)?;
    memory::initialize(tables, ram);
    let app = PROCESS.call_once(|| Process {
        boot,
        root,
        service,
        providers,
        go_runtime,
        go_smp,
        go_cluster_smp: go_smp && cluster,
        policy,
    });
    process::launch(app)
}

fn entry_frame(pc: u64, sp: u64, args: [u64; 4]) -> Frame {
    let mut frame = Frame::new(pc, sp);
    let [a, b, c, ..] = machine::INPUTS;
    [
        frame.regs[a],
        frame.regs[b],
        frame.regs[c],
        frame.regs[machine::START_RX],
    ] = args;
    #[cfg(target_arch = "loongarch64")]
    {
        frame.lasx = u64::from(machine::has_lasx());
    }
    frame
}

fn dispatch(app: &Process, frame: &mut Frame, sampled: Option<&mut [u64; 2]>) -> bool {
    dispatch_inner(app, frame, sampled, None)
}

struct Submitted {
    reply: Reply,
    cursors: (u64, u64, u64, u64),
}
fn decode(frame: &Frame) -> Request {
    let regs = &frame.regs;
    let [h, method, a, b, c, d] = machine::INPUTS;
    Request {
        number: regs[machine::NUMBER],
        handle: regs[h],
        method: regs[method],
        args: [regs[a], regs[b], regs[c], regs[d]],
    }
}

fn dispatch_inner(
    app: &Process,
    frame: &mut Frame,
    sampled: Option<&mut [u64; 2]>,
    submitted: Option<Submitted>,
) -> bool {
    let next = frame.pc;
    if !process::active()
        .as_ref()
        .is_some_and(|t| t.address.permits(next, 1, 4))
    {
        fail("native continuation");
    }
    let req = decode(frame);
    let regs = &mut frame.regs;
    let mut guard = threads::endpoint(threads::current());
    let Endpoint { mapping, pair } = guard.as_mut().unwrap_or_else(|| fail("native thread"));
    if req.number == INVOKE
        && req.method == 0x526
        && pair.is_self(UserRole::Sender, req.handle)
        && req.args[1..] == [0, 0, 0]
    {
        pair.retire_application()
            .unwrap_or_else(|_| fail("native endpoint retirement"));
        threads::stop(req.args[0]);
        return true;
    }
    let before = pair.cursors().2;
    // A local sender already committed this Invoke. Never reread its
    // SQE or retry a partial submission, even on an error return.
    let Reply(status, value, other) = match submitted {
        None => mapping.submit(app, pair, req, machine::ticks()),
        Some(done) => {
            if pair.cursors() != done.cursors
                || req.number != INVOKE
                || !matches!(req.method, 0x510 | 0x511)
            {
                fail("Native queued receipt changed");
            }
            done.reply
        }
    };
    if req.number == INVOKE && req.method == 0x510 {
        let (head, ack, ..) = pair.cursors();
        service_queue(app, pair, req.args[2] != 1 || head - ack != 1, sampled);
    }
    mapping.publish(pair, before);
    let [s, a, b, ..] = machine::OUTPUTS;
    regs[s] = status as u64;
    regs[a] = value;
    regs[b] = other;
    if req.number == INVOKE
        && req.method == 0x407
        && req.args == [0; 4]
        && status == 0
        && (managed::safe_point(frame, pair) || managed::web::safe_point(frame, pair))
    {
        return true;
    }
    if req.number == INVOKE && req.method == 0x511 && status == 0 {
        let (head, ack, tail, _) = pair.cursors();
        if head == ack && ack == tail {
            threads::signals(app, frame);
        }
        return true;
    }
    if req.number == INVOKE && req.method == 0x510 {
        threads::resume_child(app, req, frame).unwrap_or_else(|e| fail(e));
    }
    threads::waiting(threads::current()) || resident::blocked(threads::current())
}

fn finish(status: u64) -> ! {
    let count = OPERATIONS.load(Ordering::Relaxed);
    log(format_args!(
        "GLENDA:NATIVE EXIT status={status} requests={count}"
    ));
    machine::shutdown()
}

#[inline(never)]
fn service_queue(
    app: &Process,
    pair: &mut Pair<'_>,
    batch: bool,
    mut sampled: Option<&mut [u64; 2]>,
) {
    let mut inbox = Inbox([0; 1024]);
    for _ in 0..CAPACITY {
        let Some(receiver) = pair.next_receiver(threads::waiting(threads::current())) else {
            break;
        };
        let identity = receiver == DATA_RECEIVE_HANDLE;
        let request = Request {
            number: INVOKE,
            handle: receiver,
            method: 0x601,
            args: [1, 0, 0, 0],
        };
        let received = pair.invoke(
            app.boot,
            UserRole::Receiver,
            request,
            machine::ticks(),
            &mut inbox,
        );
        if received.0 == glenda_core::cspace::AGAIN {
            // Take may expire one queue while the other still has work.
            continue;
        }
        if received.0 != 0 {
            fail("native receive");
        }
        let data = &inbox.0[32..160];
        let id = read(data, 0);
        if read(data, 24) != UserRole::Sender.principal() {
            fail("native binding");
        }
        let mut p = [0u64; 32];
        let image = process::meta();
        p[..6].copy_from_slice(&[
            gate as *const () as u64,
            threads::pid(),
            threads::logical(threads::current()),
            image.epoch,
            read(data, 32) & 0xffff_ffff,
            read(data, 40) & 0xffff,
        ]);
        for (i, word) in p[6..14].iter_mut().enumerate() {
            *word = read(data, 64 + i * 8);
        }
        p[25..29].copy_from_slice(&image.images);
        p[29..].copy_from_slice(&[BINDING, INITIAL_TP, image.client]);
        let count = OPERATIONS.fetch_add(1, Ordering::Relaxed);
        // B2 is the untagged binding. A valid short-call grant is
        // neither a B2 grant nor a reason to abort the service loop.
        if read(data, 8) != 0
            || identity
                && !(app.policy.identity_endpoint
                    && image.unix
                    && app.policy.allows(3)
                    && p[6] == 3
                    && p[4] == 1
                    && p[5] == 12
                    && p[7] == 0)
        {
            p[14] = 13;
        } else if batch && (app.go_runtime || matches!((p[6], p[4]), (1 | 2, _) | (3, 2..=5))) {
            // Image, thread and process lifetime operations need the
            // original one-record trap frame and a quiescent channel.
            // Managed handoff owns a separate single pending operation.
            p[14] = 16;
        } else if managed::owns(app, p[1]) {
            if managed::submit(id, &p) {
                threads::park(id);
                break;
            }
            p[14] = (-2i64) as u64;
        } else if app.go_runtime
            && image.unix
            && app.policy.allows(p[6])
            && managed::web::submit(id, &p)
        {
            threads::park(id);
            break;
        } else if !app.policy.allows(p[6]) {
            p[14] = 13;
        } else if image.unix && image.images[3] == 0 && p[6] == 1 && p[4] != 1 {
            // Static musl receives Images.inspect only, never Images.link.
            p[14] = 2; // RuntimeError.Denied
        } else if p[6] == 43 && !(app.go_runtime && image.client == 1 && !image.unix) {
            p[14] = 13;
        } else if app.go_smp && !go_smp::allows(p[6], p[4], app.go_cluster_smp) {
            p[14] = 13;
        } else if !app.go_smp && !image.unix && !matches!(p[6], 42 | 43) {
            p[14] = 9;
        } else {
            let code = [p[6], p[4]];
            app.service.call(&mut p).unwrap_or_else(|e| fail(e));
            // Only retain a successfully dispatched static service code.
            // No dynamic handles, user payload, identifier or address.
            if p[14] == 0
                && code[0] < 64
                && code[1] < 256
                && let Some(sample) = sampled.as_deref_mut()
            {
                *sample = code;
            }
        }
        if EXIT.load(Ordering::Acquire) != u64::MAX {
            break;
        }
        let blocked = !identity && resident::blocked(threads::current());
        if crate::platform::show_details()
            && (count < 48
                || count < 3000 && (p[14] != 0 || threads::pid() > 1)
                || image.unix
                    && ((p[6] == 5 && matches!(p[4], 2 | 9 | 11 | 12) && p[7] as u32 > 2)
                        || p[6] == 8 && p[4] == 6))
        {
            log(format_args!(
                "native B2 seq={count} pid={} tid={} handle={} op={} n={} fd={} business={} value={:#x} blocked={blocked}",
                threads::pid(),
                p[2],
                p[6],
                p[4],
                p[5],
                p[7] as u32,
                p[14],
                p[15]
            ));
        }
        if blocked {
            threads::park(id);
            continue;
        }
        if p[16] > 64 {
            fail("native reply length");
        }
        reply_payload(&mut inbox, p[16] as usize, &p[17..25]);
        let reply = Request {
            number: INVOKE,
            handle: receiver,
            method: 0x602,
            args: [id, p[14], p[15], p[16]],
        };
        if pair
            .invoke(
                app.boot,
                UserRole::Receiver,
                reply,
                machine::ticks(),
                &mut inbox,
            )
            .0
            != 0
        {
            fail("native reply");
        }
    }
}

fn reply_payload(inbox: &mut Inbox, len: usize, words: &[u64]) {
    if len != 0 {
        inbox.0.fill(0);
        inbox.0[..8].copy_from_slice(b"GIC1\x01\0\0\0");
        inbox.0[8..12].copy_from_slice(&0x602u32.to_le_bytes());
        inbox.0[12..14].copy_from_slice(&((len + 32) as u16).to_le_bytes());
        inbox.0[14] = len as u8;
        for i in 0..len {
            inbox.0[32 + i] = (words[i / 8] >> ((i % 8) * 8)) as u8;
        }
    }
}

fn now() -> u64 {
    PROCESS
        .get()
        .map_or(0, |app| app.boot.now_ns(machine::ticks()))
}

fn copy_user(task: u64, write: bool, user: u64, kernel: u64, len: u64) -> bool {
    if !(1..=64).contains(&task) {
        return false;
    }
    let task = process::task(task);
    let Some(mem) = task.as_ref().map(|t| &t.address) else {
        return false;
    };
    if !mem.permits(user, len, if write { 2 } else { 1 }) {
        return false;
    }
    if len == 0 {
        return true;
    }
    let (src, dst) = if write {
        (kernel, mem.alias(user))
    } else {
        (mem.alias(user), kernel)
    };
    // SAFETY: Native provider code holds an exclusive kernel buffer, and
    // the gate pins the checked user mapping until the transfer returns.
    unsafe {
        access::transfer(src, dst, len);
    }
    true
}

extern "C" fn gate(h: u64, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let Some(app) = PROCESS.get() else {
        return errno(14);
    };
    let image = process::meta();
    if h == 43 {
        if !app.go_runtime || image.client != 1 || image.unix {
            return errno(13);
        }
        return match op {
            1 if b <= 65536 && c | d == 0 => gate(0, 7, a, b, 2, 0),
            2 if c | d == 0 => gate(0, 6, a, b, 0, 0),
            3 if a | b | c | d == 0 => crate::sources::wall_ns(),
            0x210..=0x25e => managed::command(app, op, a, b, c, d),
            4..=0x2ff => resident::platform(op, a, b, c, d),
            _ => errno(22),
        };
    }
    // The existing execution adapter uses these internal operations for
    // Threads, process exit, the resident window and the synchronous word wait.
    if !image.unix
        && (h != 0
            || !(op == 21
                || app.go_runtime && matches!(op, 6 | 7)
                || app.go_smp && matches!(op, 8 | 13..=18 | 22)))
    {
        return errno(13);
    }
    if h != 0 || matches!(op,18..=20|22|23|25..=28|30|31) {
        if h == 0 && matches!(op, 22 | 25 | 26 | 28 | 31) && !app.service.owns(a, b) {
            return errno(14);
        }
        return resident::call(h, op, a, b, c, d);
    }
    if op == 24 {
        return if a | b | c | d == 0 && app.providers {
            threads::fork()
        } else {
            errno(22)
        };
    }
    if op == 29 {
        return process::exec(app, a, b, c, d);
    }
    if matches!(op, 32..=34) {
        return threads::managed(app, op, a, b, c, d);
    }
    let mut task = process::active();
    let Some(process::Task {
        address: mem,
        objects,
        ..
    }) = task.as_mut()
    else {
        return errno(14);
    };
    match op {
        1 | 2 => {
            if !(app.service.owns(b, c) || resident::owns(b, c)) || !mem.permits(a, c, op as u8) {
                return errno(14);
            }
            let (src, dst) = if op == 1 {
                (mem.alias(a), b)
            } else {
                (b, mem.alias(a))
            };
            // SAFETY: The disjoint service and pinned user ranges have
            // been checked for their respective access directions.
            unsafe {
                access::transfer(src, dst, c);
            }
            0
        }
        3 => mem.mmap(b, c, d),
        4 => mem.edit(a, b, Some(c)),
        5 => mem.edit(a, b, None),
        6 if mem.permits(a, b, 2) && b <= 1 << 20 => {
            let mut scratch = [0u8; 256];
            for off in (0..b).step_by(scratch.len()) {
                let n = (b - off).min(scratch.len() as u64);
                if let Err(e) = crate::sources::random(&mut scratch[..n as usize]) {
                    return e as u64;
                }
                // SAFETY: The entire destination is writable and pinned.
                unsafe { access::transfer(scratch.as_ptr() as u64, mem.alias(a + off), n) }
            }
            b
        }
        7 if matches!(c, 1 | 2) && mem.permits(a, b, 1) => {
            let mut scratch = [0u8; 256];
            for off in (0..b).step_by(scratch.len()) {
                let n = (b - off).min(scratch.len() as u64);
                // SAFETY: The entire source is readable and pinned.
                unsafe { access::transfer(mem.alias(a + off), scratch.as_mut_ptr() as u64, n) }
                for &byte in &scratch[..n as usize] {
                    machine::put(byte);
                }
            }
            b
        }
        8 if b == 1 => {
            EXIT.store(a as u32 as u64, Ordering::Release);
            0
        }
        9 => {
            if a == 0 {
                crate::sources::wall_ns()
            } else {
                app.boot.now_ns(machine::ticks())
            }
        }
        10..=12 => objects::request(app, mem, objects, op, a, b, c, d),
        13..=17 => threads::request(app, mem, image, objects.stable_sequence(), op, a, b, c, d),
        21 if d == 0
            && a.checked_add(c).is_some_and(|e| e <= HEAP_BYTES)
            && mem.permits(HEAP + a, c, 2) =>
        {
            let Ok(input) = app.root.get(b"input") else {
                return errno(9);
            };
            let Some(source) = input.get(b as usize..) else {
                return 0;
            };
            let n = source.len().min(c as usize);
            // SAFETY: File and pinned destination are separate boot grants.
            unsafe {
                access::transfer(source.as_ptr() as u64, mem.alias(HEAP + a), n as u64);
            }
            n as u64
        }
        _ => errno(38),
    }
}
