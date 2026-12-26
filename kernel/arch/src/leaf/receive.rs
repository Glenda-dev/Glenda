//! Boot-only carrier for the separately signed go-receive leaf. The kernel
//! owns the task table and both cframe slots across returns from module code.
//! No module address or foreign stack pointer survives a successful drain.
use super::{CODE, Image, PAGE, STACK, STACK_BYTES, glenda_leaf_call, log, machine};
use crate::platform::fail;
use glenda_go_runtime::{
    Error, Layout,
    heap::{Allocation, Heap},
    lifecycle::{Delivery, Executor, Phase, Task, Wait},
};

mod khandle;
mod load;
mod mark;
mod pins;
mod select;

type Frame = [u64; 4];

pub(super) const GAP: u64 = 18 * PAGE;
pub(super) const DATA: u64 = PAGE * 3;
const NODE: Layout<'static> = Layout {
    bytes: 16,
    pointer_bytes: 8,
    bitmap: &[1],
};

/// No address into the retired image, heap, task pool or stack may escape.
pub(super) struct Retired {
    pub(super) generation: u64,
    pub(super) table_bytes: u64,
    task: Task,
    wait: Wait,
    allocation: Allocation,
    pins: pins::Held,
}

#[repr(C)]
struct Carrier<'h, 'a> {
    gate: extern "C" fn(&mut Carrier, u64, u64, u64, u64) -> u64,
    parameter: u64,
    channel: u64,
    parent: u64,
    output: u64,
    shadow: u64,
    suspended: u64,
    child: u64,
    registered: bool,
    available: bool,
    allocated: bool,
    published: bool,
    released: bool,
    closed: bool,
    top: u64,
    hardware_tls: u64,
    heap: &'h mut Heap<'a, 4, 2>,
    live_child: Allocation,
    garbage: Option<Allocation>,
}

#[track_caller]
fn require(ok: bool) {
    if !ok {
        log(format_args!(
            "GLENDA:GO_INVARIANT line={}",
            core::panic::Location::caller().line()
        ));
        fail("Go diagnostic ABI")
    }
}

impl Carrier<'_, '_> {
    fn stack(&self, address: u64, words: u64) -> *mut u64 {
        let lower = if self.hardware_tls != 0 {
            self.top - crate::carrier::STACK_BYTES
        } else if self.top == STACK + GAP {
            STACK + DATA + PAGE
        } else {
            STACK + GAP + PAGE
        };
        require(address.is_multiple_of(8) && address >= lower && address <= self.top - words * 8);
        address as *mut u64
    }

    fn tls(&self) -> u64 {
        if self.hardware_tls != 0 {
            require(
                crate::carrier::tls() == self.hardware_tls
                    && core::ptr::from_ref(self).addr() as u64 == self.hardware_tls + 64,
            );
        }
        (&raw const self.shadow).addr() as u64
    }

    fn shadow_slot(&self, index: usize) -> u64 {
        // SAFETY: Only the trusted ABI can publish this aligned stack record.
        // The current callback runs before the publishing function returns.
        unsafe { *self.stack(self.shadow, index as u64 + 1).add(index) }
    }

    fn invoke(&mut self, entry: u64, op: u64) -> u64 {
        require(self.shadow == 0 && self.suspended == 0);
        // SAFETY: The signed leaf has an RX entry and an exclusive guarded
        // stack. It borrows this boot CPU's carrier for synchronous callbacks.
        let status = if self.hardware_tls == 0 {
            unsafe { glenda_leaf_call(entry, self.top, op, self as *mut Self as u64) }
        } else {
            require(
                crate::carrier::tls() == self.hardware_tls
                    && core::ptr::from_ref(self).addr() as u64 == self.hardware_tls + 64,
            );
            // SAFETY: The native root already maps the approved RX entry and
            // execution is already on this carrier's checked, guarded stack.
            let invoke: unsafe extern "C" fn(u64, *mut Self) -> u64 =
                unsafe { core::mem::transmute(entry) };
            unsafe { invoke(op, self) }
        };
        require(self.shadow == 0);
        status
    }

    fn lend(&mut self, parent: &mut Frame, child: &mut Frame) {
        self.parent = parent.as_mut_ptr() as u64;
        self.child = child.as_mut_ptr() as u64;
    }

    fn start<const N: usize>(
        &mut self,
        e: &mut Executor<'_, N>,
        entry: u64,
        immediate: bool,
    ) -> (Task, Delivery) {
        self.start_before_park(e, entry, immediate, |_| None)
    }

    fn start_before_park<const N: usize>(
        &mut self,
        e: &mut Executor<'_, N>,
        entry: u64,
        immediate: bool,
        submit: impl FnOnce(Wait) -> Option<u64>,
    ) -> (Task, Delivery) {
        let task = e.spawn().unwrap();
        require(e.enter(task).unwrap().is_none());
        self.available = immediate;
        self.allocated = false;
        self.published = false;
        self.released = false;
        self.closed = false;
        self.output = 0;
        let start = e
            .receive_before_park(
                task,
                self.parameter,
                |parent, child| {
                    self.lend(parent, child);
                    match self.invoke(entry, 1) {
                        0 if self.suspended == 0 => Some(self.output),
                        1 if self.published && self.suspended == self.parent => None,
                        _ => fail("Go start"),
                    }
                },
                submit,
            )
            .unwrap();
        (task, start)
    }

    fn resume<const N: usize>(
        &mut self,
        e: &mut Executor<'_, N>,
        entry: u64,
        task: Task,
        ready: bool,
    ) -> Delivery {
        e.resume_receive(task, self.resume_call(entry, ready))
            .unwrap()
    }

    fn resume_call(
        &mut self,
        entry: u64,
        ready: bool,
    ) -> impl FnOnce(&mut Frame, &mut Frame, u64) -> Option<u64> {
        move |parent, child, value| {
            self.lend(parent, child);
            self.available = ready;
            self.channel = value;
            match self.invoke(entry, 2) {
                1 if !self.released => None,
                0 if self.released => Some(self.output),
                _ => fail("Go resume"),
            }
        }
    }

    fn measure(&mut self, e: &mut Executor<'_, 2>, entry: u64) {
        for immediate in [true, false] {
            sample(if immediate { "immediate" } else { "suspend" }, |_| {
                let before = machine::ticks();
                let (task, result) = self.start(e, entry, immediate);
                match (immediate, result) {
                    (true, Delivery::Complete(42)) => require(!self.allocated),
                    (false, Delivery::Waiting(wait)) => {
                        self.suspended = 0;
                        require(e.signal(wait, 31) == Ok(true));
                        require(self.resume(e, entry, task, true) == Delivery::Complete(42));
                    }
                    _ => fail("Go timed delivery"),
                }
                e.exit(task).unwrap();
                machine::ticks().wrapping_sub(before)
            });
        }
    }

    fn check_roots(&mut self, roots: &[u64], expected: usize) {
        require(roots == [self.parameter]);
        require(self.heap.sweep(roots) == Ok(expected) && self.heap.live_count() == 2);
        require(self.heap.read(self.live_child).is_ok());
    }
}

extern "C" fn gate(c: &mut Carrier, op: u64, a: u64, b: u64, n: u64) -> u64 {
    match op {
        1 => {
            require(!c.registered && a == (&raw mut c.channel).addr() as u64);
            c.registered = true;
        }
        2 => {
            require(c.registered && a == c.tls() && c.shadow == 0 && matches!(n, 2 | 3));
            let s = c.stack(b, n + 2);
            // SAFETY: The active LLGo function lent a checked shadow frame.
            unsafe {
                for i in 2..n + 2 {
                    require(*s.add(i as usize) == 0);
                }
                *s = 0;
                *s.add(1) = n;
            }
            c.shadow = b;
        }
        3 => {
            require(a == c.tls() && b != 0 && b == c.shadow);
            c.shadow = 0;
        }
        4 => {
            require(
                a == (&raw mut c.channel).addr() as u64
                    && n == 1
                    && c.shadow_slot(1) == 2
                    && c.shadow_slot(2) == c.parameter
                    && c.shadow_slot(3) == a,
            );
            // SAFETY: The signed compiler supplied the receive result slot
            // on the guarded stack and the executor lent an exclusive child.
            unsafe {
                *c.stack(b, 1) = if c.available { c.channel } else { 0 };
                if !c.available {
                    *(c.child as *mut Frame) = [0, deliver as *const () as u64, (1 << 32) | 1, 0];
                    c.suspended = c.child;
                }
            }
            return u64::from(c.available);
        }
        5 => {
            require(
                !c.allocated && a == 32 && c.suspended == c.child && c.shadow_slot(3) == c.child,
            );
            let roots = [c.shadow_slot(2)];
            require(roots == [c.parameter]);
            if let Some(dead) = c.garbage.take() {
                let address = c.heap.address(dead).unwrap();
                c.check_roots(&roots, 2);
                require(c.heap.read(dead) == Err(Error::Stale));
                let fresh = c.heap.allocate(NODE).unwrap();
                require(c.heap.address(fresh) == Ok(address) && c.heap.read(fresh) == Ok([0, 0]));
                c.heap.scalar(fresh, 1, 99).unwrap();
            }
            c.allocated = true;
            return c.parent;
        }
        6 => {
            require(
                !c.published
                    && c.allocated
                    && a == 1
                    && b == c.parent
                    && b == c.suspended
                    && c.shadow_slot(2) == b
                    && c.shadow_slot(3) == 0,
            );
            c.published = true;
        }
        7 => {
            require(!c.released && a == c.child && c.shadow_slot(4) == a);
            // SAFETY: Both frames remain lent until the generated return.
            require(unsafe { *(c.parent as *const u64) == 0 });
            c.released = true;
        }
        _ => fail("Go unknown runtime import"),
    }
    0
}

extern "C" fn deliver(tls: u64, child: u64, result: u64) -> i32 {
    // SAFETY: The verified parent invokes this registered leaf with the TLS
    // pointer obtained from the current carrier. Only this CPU is executing.
    let c =
        unsafe { &mut *((tls - core::mem::offset_of!(Carrier, shadow) as u64) as *mut Carrier) };
    require(
        c.shadow_slot(1) == 3
            && c.shadow_slot(2) == c.parent
            && c.shadow_slot(4) == c.child
            && child == c.child
            && c.suspended == 0
            && !c.released,
    );
    if !c.available {
        return 1;
    }
    let out = c.stack(result, 2);
    // SAFETY: The generated resume's local result buffer contains u64, bool.
    unsafe {
        *out = c.channel;
        *out.add(1) = u64::from(!c.closed);
    }
    0
}

fn sample(kind: &str, mut work: impl FnMut(bool) -> u64) {
    const N: usize = 1000;
    const _: () = assert!(PAGE + size_of::<[u64; N]>() as u64 <= DATA);
    // SAFETY: Exclusive scratch on the second and third mapped pages.
    // Only the boot CPU is active and the timed closure does not reenter.
    let samples = unsafe { &mut *((STACK + PAGE) as *mut [u64; N]) };
    work(false);
    for value in &mut *samples {
        *value = work(true);
    }
    samples.sort_unstable();
    let total: u64 = samples.iter().sum();
    log(format_args!(
        "GLENDA:GO_METRIC {kind} n={N} ticks={total} p50={} p99={} p999={} max={}",
        samples[499], samples[989], samples[998], samples[999]
    ));
}

fn carrier<'h, 'a>(
    heap: &'h mut Heap<'a, 4, 2>,
    live_child: Allocation,
    parameter: u64,
    top: u64,
) -> Carrier<'h, 'a> {
    Carrier {
        top,
        hardware_tls: 0,
        gate,
        heap,
        live_child,
        garbage: None,
        parameter,
        channel: 31,
        parent: 0,
        output: 0,
        shadow: 0,
        suspended: 0,
        child: 0,
        registered: false,
        available: true,
        allocated: false,
        published: false,
        released: false,
        closed: false,
    }
}

pub(super) fn run(image: &Image, table_bytes: u64, old: Option<&Retired>) -> Retired {
    let generation = old.map_or(1, |prev| {
        require(table_bytes == prev.table_bytes);
        prev.generation.checked_add(1).unwrap()
    });
    let measure = generation <= 2;
    log(format_args!("GLENDA:GO_GENERATION {generation}"));
    // SAFETY: The temporary diagnostic root maps three private RW pages
    // below the stack guard. The first page holds disjoint integer arrays
    // for the stopped heap and timed frame pool. The other two hold samples.
    let workspace = unsafe { &mut *(STACK as *mut load::Workspace) };
    let mut heap = Heap::new(&mut workspace.span, generation).unwrap();
    let root = heap.allocate(NODE).unwrap();
    let live_child = heap.allocate(NODE).unwrap();
    let dead = heap.allocate(NODE).unwrap();
    let other = heap.allocate(NODE).unwrap();
    heap.link(root, 0, Some(live_child)).unwrap();
    heap.scalar(root, 1, 11).unwrap();
    // A scalar with precisely the value of a valid pointer must not retain it.
    heap.scalar(live_child, 1, heap.address(dead).unwrap())
        .unwrap();
    heap.link(dead, 0, Some(other)).unwrap();
    heap.link(other, 0, Some(dead)).unwrap();
    let parameter = heap.address(root).unwrap() + 8;
    let mut retired = None;
    let mut replay = 0;
    let mut c = carrier(&mut heap, live_child, parameter, STACK + STACK_BYTES);
    let resume = c.invoke(image.entry, 0);
    require(
        c.registered
            && image.segments.iter().any(|s| {
                s.flags == 5 && (CODE + s.offset..CODE + s.offset + s.bytes).contains(&resume)
            }),
    );
    let mut pool = [[0; 4]; 4];
    let mut e = Executor::<2>::new(&mut pool, generation, resume).unwrap();
    e.bind_channel(deliver as *const () as u64).unwrap();
    if measure {
        c.measure(&mut e, image.entry);
        load::measure(
            &mut c,
            &mut workspace.frames,
            generation,
            resume,
            image.entry,
        );
    }
    c.garbage = Some(dead);
    for immediate in [true, false] {
        let (task, start) = c.start(&mut e, image.entry, immediate);
        if immediate {
            require(start == Delivery::Complete(42) && !c.allocated);
            log(format_args!("GLENDA:GO_IMMEDIATE result={}", c.output));
        } else {
            let Delivery::Waiting(mut wait) = start else {
                fail("Go wait")
            };
            c.suspended = 0;
            let pins = pins::Held::acquire(&mut e, wait, old);
            retired = Some(Retired {
                pins,
                generation,
                table_bytes,
                task,
                wait,
                allocation: root,
            });
            if let Some(old) = old {
                require(e.signal(old.wait, 99) == Err(Error::Stale));
                require(
                    e.resume_receive(old.task, |_, _, _| fail("Go retired resume"))
                        == Err(Error::Stale),
                );
                require(c.heap.read(old.allocation) == Err(Error::Stale));
                log(format_args!("GLENDA:GO_STALE wait=1 resume=1 heap=1"));
            }
            // The suspended task owns one pair. Another G must be able
            // to run while its roots and both frames remain published.
            let (other, result) = c.start(&mut e, image.entry, true);
            require(result == Delivery::Complete(42) && e.spawn() == Err(Error::Capacity));
            e.exit(other).unwrap();
            require(e.roots(&mut [0]).unwrap() == [parameter]);
            require(e.retire() == Err(Error::State));
            pins::closed(&mut e, wait);
            log(format_args!("GLENDA:GO_SUSPEND frames=2 unload=busy"));
            for ready in [false, true] {
                c.check_roots(e.roots(&mut [0]).unwrap(), usize::from(!ready));
                if !ready && measure {
                    sample("gc", |_| {
                        let a = c.heap.allocate(NODE).unwrap();
                        let b = c.heap.allocate(NODE).unwrap();
                        c.heap.link(a, 0, Some(b)).unwrap();
                        c.heap.link(b, 0, Some(a)).unwrap();
                        let before = machine::ticks();
                        c.check_roots(e.roots(&mut [0]).unwrap(), 2);
                        machine::ticks().wrapping_sub(before)
                    });
                }
                let result = if ready {
                    mark::parked(&mut c, &e, task, root, generation);
                    let owner = c.tls();
                    let mut peer = carrier(c.heap, live_child, parameter, STACK + GAP);
                    // The channel is a registered module global. The second
                    // TLS borrows its registration only for this resume.
                    peer.registered = c.registered;
                    require(peer.tls() != owner);
                    let value = settle(6, |message| {
                        require(
                            e.signal(wait, message) == Ok(true)
                                && e.signal(wait, 99) == Err(Error::Stale),
                        );
                        replay += pins.reject_replay(&mut e);
                        let result = peer.resume(&mut e, image.entry, task, true);
                        require(
                            result == Delivery::Complete(42) && peer.released && peer.shadow == 0,
                        );
                        peer.output
                    });
                    require(!c.released && c.tls() == owner && c.shadow == 0);
                    c.output = value;
                    log(format_args!(
                        "GLENDA:GO_TRANSFER tasks=2 stacks=2 guards=3 tls=2 replies=1 ack=1"
                    ));
                    Delivery::Complete(value)
                } else {
                    require(e.signal(wait, 0).unwrap() && e.signal(wait, 99).is_err());
                    e.resume_callback(pins.callback, c.resume_call(image.entry, false))
                        .unwrap()
                };
                require(e.signal(wait, 99).is_err());
                match (ready, result) {
                    (false, Delivery::Waiting(next)) => {
                        wait = next;
                        log(format_args!("GLENDA:GO_RESUSPEND roots=1"));
                    }
                    (true, Delivery::Complete(42)) => log(format_args!(
                        "GLENDA:GO_RETURN result={} release=1",
                        c.output
                    )),
                    _ => fail("Go delivery"),
                }
            }
        }
        e.exit(task).unwrap();
    }
    let retired = retired.unwrap();
    retired.pins.finish(&mut e, &retired, replay);
    require(c.invoke(image.entry, 3) == 0 && c.invoke(image.entry, 4) == 0);
    c.registered = false;
    c.parameter = 0;
    require(
        e.roots(&mut [0]).unwrap().is_empty()
            && c.heap.sweep(&[]) == Ok(2)
            && c.heap.live_count() == 0,
    );
    log(format_args!(
        "GLENDA:GO_GC shadow=2 parked=1 resuspended=0 drained=2 reuse=1"
    ));
    log(format_args!("GLENDA:GO_DRAIN"));
    retired
}

// The original receiver owns the reply ID, which never crosses the
// continuation boundary. Only scalar payload and result cross carriers.
pub(crate) fn settle(principal: u64, run: impl FnOnce(u64) -> u64) -> u64 {
    use glenda_core::{
        cspace::{STALE, Space},
        invoke::{DENIED, Reply},
        ipc::{Channel, Receiver},
    };
    let mut sender = Space::<2>::new(1);
    let mut receiver = Space::<2>::new(1);
    sender.install(1, 7, 6, 1 << 10, false).unwrap();
    receiver.install(1, 7, 6, 1 << 11, false).unwrap();
    let mut ids = 0;
    let mut q = Channel::<8, 2>::new(&mut sender, 5, 7, 1, &mut ids, 1, 8).unwrap();
    let owner = Receiver {
        space: &receiver,
        h: 1,
        principal,
        instance: 1,
    };
    let mut sq = [0; 128];
    sq[0] = 1;
    sq[8] = 1;
    sq[44] = 8;
    sq[64] = 31;
    require(q.submit(1, 0, 1, 0, |_| sq) == Reply(0, 1, 1));
    let mut out = [0; 1024];
    require(q.take(owner, 1, 0, &mut out) == Ok(Reply(0, 1, 0)));
    let id = u64::from_le_bytes(out[32..40].try_into().unwrap());
    let message = u64::from_le_bytes(out[96..104].try_into().unwrap());
    let result = run(message);
    require(
        q.reply(
            Receiver {
                principal: 9,
                ..owner
            },
            id,
            0,
            result,
            0,
            None,
        ) == Err(DENIED),
    );
    require(
        q.reply(
            Receiver {
                instance: 2,
                ..owner
            },
            id,
            0,
            result,
            0,
            None,
        ) == Err(STALE),
    );
    q.reply(owner, id, 0, result, 0, None).unwrap();
    require(q.reply(owner, id, 0, 99, 0, None) == Err(STALE));
    let cq = q.completion(0).unwrap();
    require(
        cq[..8] == 1u64.to_le_bytes() && cq[8..24] == [0; 16] && cq[24..32] == result.to_le_bytes(),
    );
    q.ack(1, 1).unwrap();
    require(q.completion(0).is_none() && q.completion(1).is_none() && q.cursors() == (1, 1, 1, 2));
    result
}

/// Boot-owned storage remains pinned across two separate 040A lifetimes.
/// No raw pointer to either service's stack or data page is retained.
pub(crate) struct ReceiveJob<'a> {
    image: &'a Image,
    heap: Heap<'a, 4, 2>,
    parameter: u64,
    child: Allocation,
    pool: Option<&'a mut [Frame; 4]>,
    pending: Option<(Executor<'a, 2>, Task, Wait, u64)>,
    first: Option<(u64, u64, u64)>,
    result: Option<u64>,
    keep: bool,
    message: Option<u64>,
    handles: khandle::Handles,
}

impl ReceiveJob<'_> {
    pub(crate) fn image(&self) -> Image {
        Image {
            entry: self.image.entry,
            name: self.image.name,
            segments: self.image.segments.clone(),
        }
    }

    // NewGen 36993b18, LLVM 23.1.7, rescue review 1. Only this
    // isolated diagnostic admits a second, page-aligned scalar entry.
    pub(crate) fn policy(&self) -> Image {
        use sha2::{Digest, Sha256};
        let mut image = self.image();
        const OFFSET: u64 = 3 * PAGE;
        let approved = match machine::MACHINE {
            183 => "280ba9fe9c7c0549d58eee34e0e2b8fbe05c6b6ec40d719f6864624eb3bf733c",
            243 => "758a0915456b7cc940a168913cb98d43fb5b1dbb51041c4604b1b167ead9194c",
            62 => "b143879b63c9b050b0b5ce48df7fc54f906e4e5a621a68ca96c2019b6ebc5abd",
            _ => fail("policy ISA"),
        };
        require(
            image.name == glenda_module::GO_DIAGNOSTIC
                && image
                    .segments
                    .iter()
                    .any(|s| s.flags == 5 && s.offset == 2 * PAGE && s.bytes == 2 * PAGE),
        );
        let va = super::ARENA.get().unwrap().region.va + super::TABLE_BYTES + STACK_BYTES + OFFSET;
        // SAFETY: The approved loader has finished relocating and zero
        // padding this RX page. Exclusive boot ownership prevents staging
        // writes. No borrowed slice survives activation.
        let hash =
            Sha256::digest(unsafe { core::slice::from_raw_parts(va as *const u8, PAGE as usize) });
        require(
            hash.iter()
                .enumerate()
                .all(|(i, b)| u8::from_str_radix(&approved[i * 2..i * 2 + 2], 16) == Ok(*b)),
        );
        image.segments.clear();
        image.segments.push(glenda_module::Segment {
            offset: OFFSET,
            bytes: PAGE,
            flags: 5,
        });
        image.entry = CODE + OFFSET;
        image
    }

    // A collector may read only the stopped chain; it cannot invoke
    // ordinary module code or allocate anything from the paused heap.
    pub(crate) fn scan_stopped(&mut self) {
        let (executor, task, _, _) = self.pending.as_ref().unwrap();
        require(
            !self.keep && self.result.is_none() && executor.phase(*task) == Ok(Phase::Suspended),
        );
        let mut storage = [0];
        let roots = executor.roots(&mut storage).unwrap();
        require(
            roots == [self.parameter]
                && self.heap.sweep(roots) == Ok(0)
                && self.heap.live_count() == 2
                && self.heap.read(self.child).is_ok(),
        );
    }

    pub(crate) fn keep_owner(&self) -> bool {
        self.keep
    }

    pub(crate) fn stopped(&mut self, message: u64) {
        require(self.keep && self.message.replace(message).is_none() && message == 31);
        self.parked_roots();
        log(format_args!("GLENDA:NATIVE_STOP saved=1 ticket=1 roots=1"));
    }

    pub(crate) fn result(&self) -> u64 {
        require(
            self.keep
                && self.pending.is_none()
                && self.message.is_none()
                && self.heap.live_count() == 0,
        );
        self.result.unwrap()
    }

    pub(crate) fn acknowledged(&mut self, principal: u64) {
        let (owner, _, tls) = self.first.unwrap();
        require(principal == owner && tls == crate::carrier::tls() && self.result() == 42);
        self.handles.release(principal);
    }

    pub(crate) fn execute(&mut self, principal: u64, sp: u64, tls: u64) -> bool {
        const {
            assert!(size_of::<Carrier>() + 64 <= PAGE as usize);
        }
        require(tls == crate::carrier::tls() && self.result.is_none());
        let mut state = carrier(&mut self.heap, self.child, self.parameter, sp);
        state.hardware_tls = tls;
        // SAFETY: This CPU exclusively owns the aligned, resident TLS page.
        // The first two words belong to the entry probe. The module clears
        // both its globals before this reference and its heap loan expire.
        let c = unsafe {
            let p = (tls + 64) as *mut Carrier;
            p.write(state);
            &mut *p
        };
        let entry = self.image.entry;
        let resume = c.invoke(entry, 0);
        require(
            c.registered
                && self.image.segments.iter().any(|s| {
                    s.flags == 5 && (CODE + s.offset..CODE + s.offset + s.bytes).contains(&resume)
                }),
        );
        if let Some((mut executor, task, wait, expected)) = self.pending.take() {
            let (old, old_stack, old_tls) = self.first.unwrap();
            require(old != principal && old_stack != sp && old_tls != tls && resume == expected);
            c.check_roots(executor.roots(&mut [0]).unwrap(), 0);
            let (other, value) = c.start(&mut executor, entry, true);
            require(value == Delivery::Complete(42) && executor.spawn() == Err(Error::Capacity));
            executor.exit(other).unwrap();
            require(
                executor.signal(wait, 0) == Ok(true)
                    && executor.signal(wait, 99) == Err(Error::Stale),
            );
            let Delivery::Waiting(next) = c.resume(&mut executor, entry, task, false) else {
                fail("native Go repark")
            };
            require(executor.signal(wait, 99) == Err(Error::Stale) && c.suspended == 0);
            c.check_roots(executor.roots(&mut [0]).unwrap(), 0);
            let peer = self
                .keep
                .then(|| self.handles.peer(principal, task, &executor, c));
            let mut deliver_value = |message| {
                require(
                    executor.signal(next, message) == Ok(true)
                        && executor.signal(next, 99) == Err(Error::Stale),
                );
                require(c.resume(&mut executor, entry, task, true) == Delivery::Complete(42));
                require(
                    c.released && c.shadow == 0 && executor.signal(next, 99) == Err(Error::Stale),
                );
                c.output
            };
            let value = if self.keep {
                deliver_value(self.message.take().unwrap())
            } else {
                settle(principal, deliver_value)
            };
            require(value == 42);
            if let Some(lease) = peer {
                self.handles.delivered(task, lease);
            }
            executor.exit(task).unwrap();
            require(executor.retire() == Ok(()) && executor.retire() == Err(Error::Stale));
            require(c.heap.sweep(&[]) == Ok(2) && c.heap.live_count() == 0);
            self.result = Some(value);
        } else {
            require(self.first.replace((principal, sp, tls)).is_none());
            let mut executor = Executor::new(
                self.pool.take().unwrap(),
                u64::MAX - u64::from(self.keep),
                resume,
            )
            .unwrap();
            executor.bind_channel(deliver as *const () as u64).unwrap();
            let a = c.heap.allocate(NODE).unwrap();
            let b = c.heap.allocate(NODE).unwrap();
            c.heap.link(a, 0, Some(b)).unwrap();
            c.heap.link(b, 0, Some(a)).unwrap();
            c.garbage = Some(a);
            let (task, Delivery::Waiting(wait)) = c.start(&mut executor, entry, false) else {
                fail("native Go wait")
            };
            require(c.garbage.is_none() && c.heap.read(a) == Err(Error::Stale));
            require(executor.roots(&mut [0]).unwrap() == [self.parameter]);
            c.suspended = 0;
            if self.keep {
                self.handles.park(principal, task, &executor, c);
            }
            self.pending = Some((executor, task, wait, resume));
        }
        require(c.invoke(entry, 3) == 0 && c.invoke(entry, 4) == 0 && c.shadow == 0);
        self.keep && self.pending.is_some()
    }

    fn parked_roots(&mut self) {
        let (executor, _, _, _) = self.pending.as_ref().unwrap();
        require(executor.roots(&mut [0]).unwrap() == [self.parameter]);
        // The saved-owner path already swept gate(5)'s garbage while marking.
        let garbage = usize::from(!self.keep);
        require(self.heap.sweep(&[self.parameter]) == Ok(garbage) && self.heap.live_count() == 2);
    }
    pub(crate) fn retired(&mut self, last: bool) {
        if last {
            require(
                self.result == Some(42) && self.pending.is_none() && self.heap.live_count() == 0,
            );
            log(format_args!(
                "GLENDA:NATIVE_RESUME threads=2 tls=2 progress=1 repark=1 result=42 replies=1 ack=1"
            ));
        } else {
            self.parked_roots();
            log(format_args!(
                "GLENDA:NATIVE_PARK frames=2 roots=1 gc=2 drained=1"
            ));
        }
    }
}

pub(super) fn native(
    boot: &'static glenda_core::boot::BootInfo<'static>,
    arena: &super::Arena,
    ram: (u64, u64, u64),
    image: &Image,
    keep: bool,
) -> Result<(), &'static str> {
    let mut span = [[0; 2]; 4];
    let mut pool = [[0; 4]; 4];
    let mut heap = Heap::new(&mut span, u64::MAX - u64::from(keep)).unwrap();
    let root = heap.allocate(NODE).unwrap();
    let child = heap.allocate(NODE).unwrap();
    heap.link(root, 0, Some(child)).unwrap();
    heap.scalar(root, 1, 11).unwrap();
    let parameter = heap.address(root).unwrap() + 8;
    let mut job = ReceiveJob {
        image,
        heap,
        parameter,
        child,
        pool: Some(&mut pool),
        pending: None,
        first: None,
        result: None,
        keep,
        message: None,
        handles: khandle::Handles::new(),
    };
    crate::carrier::receive(
        boot,
        glenda_core::boot::Memory {
            bytes: super::TABLE_BYTES,
            ..arena.region
        },
        arena.low,
        ram,
        &mut job,
    )?;
    require(job.handles.drained());
    require(pool == [[0; 4]; 4]);
    if keep {
        log(format_args!(
            "GLENDA:NATIVE_KHANDLE owners=2 copies=2 restricted=1 evicted=1 closed=1 reused=1 foreign=denied independent=1 drained=1"
        ));
    }
    Ok(())
}

/// Only the first boot CPU reaches this fixed adapter. Each activated
/// instance has a separate stack, module data, TLS, heap and frame pool.
pub(crate) fn direct_receive(image: &Image, sender: bool, sp: u64, tls: u64) {
    use crate::carrier::direct;
    let generation = if sender { u64::MAX - 2 } else { u64::MAX - 3 };
    let base = if sender {
        CODE
    } else {
        CODE + glenda_module::MAX_IMAGE / 2
    };
    let mut span = [[0; 2]; 4];
    let mut pool = [[0; 4]; 4];
    let mut heap = Heap::new(&mut span, generation).unwrap();
    let root = heap.allocate(NODE).unwrap();
    let child = heap.allocate(NODE).unwrap();
    heap.link(root, 0, Some(child)).unwrap();
    heap.scalar(root, 1, 11).unwrap();
    let parameter = heap.address(root).unwrap() + 8;
    let mut state = carrier(&mut heap, child, parameter, sp);
    state.hardware_tls = tls;
    require(crate::carrier::tls() == tls);
    // SAFETY: As in ReceiveJob, the current thread alone owns this page.
    // No TLS reference crosses to the peer's service or temporary root.
    let c = unsafe {
        let p = (tls + 64) as *mut Carrier;
        p.write(state);
        &mut *p
    };
    let entry = image.entry;
    let resume = c.invoke(entry, 0);
    require(
        c.registered
            && image.segments.iter().any(|s| {
                s.flags == 5 && (base + s.offset..base + s.offset + s.bytes).contains(&resume)
            }),
    );
    let mut e = Executor::<2>::new(&mut pool, generation, resume).unwrap();
    e.bind_channel(deliver as *const () as u64).unwrap();
    let mut cancelled = None;
    for round in 1..=glenda_core::carrier::dispatch::REQUESTS {
        let value = match round {
            3 => 37,
            4 => 43,
            _ => 31,
        };
        if sender {
            let (task, Delivery::Waiting(wait)) =
                c.start_before_park(&mut e, entry, false, |wait| {
                    if round == 3 {
                        let result = direct::request(round, wait.serial(), value);
                        require(result == Some(48));
                        result
                    } else {
                        None
                    }
                })
            else {
                fail("dispatch sender")
            };
            require(
                e.roots(&mut [0]).unwrap() == [parameter] && c.published && c.suspended == c.parent,
            );
            c.suspended = 0;
            match round {
                1 => {
                    require(e.phase(task) == Ok(Phase::Suspended));
                    let reply = direct::request(round, wait.serial(), value).unwrap();
                    require(
                        reply == 42
                            && e.signal(wait, reply) == Ok(true)
                            && e.signal(wait, 99) == Err(Error::Stale),
                    );
                    require(c.resume(&mut e, entry, task, true) == Delivery::Complete(53));
                    e.exit(task).unwrap();
                    log(format_args!(
                        "GLENDA:NATIVE_LATE wait=2 enqueue=1 result=53"
                    ));
                }
                2 => {
                    require(e.phase(task) == Ok(Phase::Suspended));
                    require(direct::request(round, wait.serial(), value).is_none());
                    // The receiver acknowledged before claim and the owner
                    // collected the cancellation. No active Go stack is popped.
                    e.retire_cancelled_receive(wait).unwrap();
                    require(
                        e.signal(wait, 99) == Err(Error::Stale)
                            && e.phase(task) == Err(Error::Stale)
                            && !c.released
                            && c.output == 0,
                    );
                    cancelled = Some((wait, c.parent, c.child));
                    log(format_args!(
                        "GLENDA:NATIVE_CANCEL wait=4 ack=1 claim=0 resume=0"
                    ));
                }
                3 => {
                    let (old, parent, child) = cancelled.take().unwrap();
                    require(
                        (parent, child) == (c.parent, c.child)
                            && e.phase(task) == Ok(Phase::Ready)
                            && e.signal(old, 99) == Err(Error::Stale)
                            && e.retire_cancelled_receive(old) == Err(Error::Stale)
                            && e.signal(wait, 99) == Err(Error::Stale),
                    );
                    require(c.resume(&mut e, entry, task, true) == Delivery::Complete(59));
                    e.exit(task).unwrap();
                    log(format_args!(
                        "GLENDA:NATIVE_EARLY wait=6 enqueue=0 reuse=2 stale=1 result=59"
                    ));
                }
                4 => {
                    require(e.phase(task) == Ok(Phase::Suspended));
                    require(direct::request(round, wait.serial(), value).is_none());
                    e.retire_cancelled_receive(wait).unwrap();
                    require(
                        e.roots(&mut []).unwrap().is_empty()
                            && e.phase(task) == Err(Error::Stale)
                            && e.signal(wait, 99) == Err(Error::Stale)
                            && !c.released
                            && c.output == 0,
                    );
                    log(format_args!(
                        "GLENDA:NATIVE_ABANDON wait=8 claim=1 roots=0 resume=0"
                    ));
                    // Reuse the vacated task slot before B finishes. The
                    // old token must not latch a result into the new wait.
                    let next = e.spawn().unwrap();
                    require(e.enter(next) == Ok(None));
                    require(e.prepare(next).unwrap().serial() == 10);
                    direct::collect_abandoned(wait.serial());
                    require(
                        e.signal(wait, 54) == Err(Error::Stale)
                            && e.retire_cancelled_receive(wait) == Err(Error::Stale)
                            && e.abort(next) == Ok(None)
                            && !c.released
                            && c.output == 0,
                    );
                    e.exit(next).unwrap();
                    log(format_args!(
                        "GLENDA:NATIVE_DISCARD wait=8 reply=1 collect=1 stale=1 resume=0"
                    ));
                }
                _ => unreachable!(),
            }
            require(e.signal(wait, 99) == Err(Error::Stale));
        } else {
            match direct::receive(round) {
                None => require(round == 2),
                Some(input) => {
                    require(round != 2 && input == value);
                    c.channel = input;
                    let (task, result) = c.start(&mut e, entry, true);
                    require(result == Delivery::Complete(input + 11));
                    e.exit(task).unwrap();
                    direct::reply(round, c.output);
                }
            }
        }
        require(e.roots(&mut []).unwrap().is_empty() && c.shadow == 0 && c.suspended == 0);
        if round < glenda_core::carrier::dispatch::REQUESTS {
            direct::barrier();
        }
    }
    if sender {
        select::run(c, &mut e, entry);
    }
    require(e.retire() == Ok(()) && c.invoke(entry, 3) == 0 && c.invoke(entry, 4) == 0);
    require(c.heap.sweep(&[]) == Ok(2) && c.heap.live_count() == 0);
}
