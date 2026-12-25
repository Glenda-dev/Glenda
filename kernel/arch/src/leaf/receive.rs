//! Boot-only carrier for the separately signed go-receive leaf. The kernel
//! owns the task table and both cframe slots across returns from module code.
//! No module address or foreign stack pointer survives a successful drain.
use super::{CODE, Image, PAGE, STACK, STACK_BYTES, glenda_leaf_call, log, machine};
use crate::platform::fail;
use glenda_go_runtime::{
    Error, Layout,
    heap::{Allocation, Heap},
    lifecycle::{Delivery, Executor, Task, Wait},
};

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
    top: u64,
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
        let lower = if self.top == STACK + GAP {
            STACK + DATA + PAGE
        } else {
            STACK + GAP + PAGE
        };
        require(address.is_multiple_of(8) && address >= lower && address <= self.top - words * 8);
        address as *mut u64
    }

    fn tls(&self) -> u64 {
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
        let status = unsafe { glenda_leaf_call(entry, self.top, op, self as *mut Self as u64) };
        require(self.shadow == 0);
        status
    }

    fn lend(&mut self, parent: &mut Frame, child: &mut Frame) {
        self.parent = parent.as_mut_ptr() as u64;
        self.child = child.as_mut_ptr() as u64;
    }

    fn start(&mut self, e: &mut Executor<'_, 2>, entry: u64, immediate: bool) -> (Task, Delivery) {
        let task = e.spawn().unwrap();
        require(e.enter(task).unwrap().is_none());
        self.available = immediate;
        self.allocated = false;
        self.published = false;
        self.released = false;
        self.output = 0;
        let start = e
            .receive(task, self.parameter, |parent, child| {
                self.lend(parent, child);
                match self.invoke(entry, 1) {
                    0 if self.suspended == 0 => Some(self.output),
                    1 if self.published && self.suspended == self.parent => None,
                    _ => fail("Go start"),
                }
            })
            .unwrap();
        (task, start)
    }

    fn resume(&mut self, e: &mut Executor<'_, 2>, entry: u64, task: Task, ready: bool) -> Delivery {
        e.resume_receive(task, |parent, child, value| {
            self.lend(parent, child);
            self.available = ready;
            self.channel = value;
            match self.invoke(entry, 2) {
                1 if !self.released => None,
                0 if self.released => Some(self.output),
                _ => fail("Go resume"),
            }
        })
        .unwrap()
    }

    fn measure(&mut self, e: &mut Executor<'_, 2>, entry: u64) {
        for immediate in [true, false] {
            sample(if immediate { "immediate" } else { "suspend" }, || {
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
        *out.add(1) = 1;
    }
    0
}

fn sample(kind: &str, mut work: impl FnMut() -> u64) {
    const N: usize = 1000;
    const _: () = assert!(PAGE + size_of::<[u64; N]>() as u64 <= DATA);
    // SAFETY: Exclusive scratch on the second and third mapped pages.
    // Only the boot CPU is active and the timed closure does not reenter.
    let samples = unsafe { &mut *((STACK + PAGE) as *mut [u64; N]) };
    work();
    for value in &mut *samples {
        *value = work();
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
    // below the stack guard. The first page belongs to this stopped heap.
    let span = unsafe { &mut *(STACK as *mut [[u64; 2]; 4]) };
    let mut heap = Heap::new(span, generation).unwrap();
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
            retired = Some(Retired {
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
            log(format_args!("GLENDA:GO_SUSPEND frames=2 unload=busy"));
            for ready in [false, true] {
                c.check_roots(e.roots(&mut [0]).unwrap(), usize::from(!ready));
                if !ready && measure {
                    sample("gc", || {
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
                    let owner = c.tls();
                    let mut peer = carrier(c.heap, live_child, parameter, STACK + GAP);
                    // The channel is a registered module global. The second
                    // TLS borrows its registration only for this resume.
                    peer.registered = c.registered;
                    require(peer.tls() != owner);
                    let value = settle(|message| {
                        require(
                            e.signal(wait, message) == Ok(true)
                                && e.signal(wait, 99) == Err(Error::Stale),
                        );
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
                    c.resume(&mut e, image.entry, task, false)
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
    require(e.retire() == Ok(()) && e.retire() == Err(Error::Stale));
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
    retired.unwrap()
}

// The original receiver owns the reply ID, which never crosses the
// continuation boundary. Only scalar payload and result cross carriers.
fn settle(run: impl FnOnce(u64) -> u64) -> u64 {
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
        principal: 6,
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
