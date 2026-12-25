//! Boot-only carrier for the separately signed go-receive leaf. The kernel
//! owns the task table and both cframe slots across returns from module code.
//! No module address or foreign stack pointer survives a successful drain.
use super::{CODE, Image, STACK, STACK_BYTES, glenda_leaf_call, log};
use crate::platform::fail;
use glenda_go_runtime::{
    Layout,
    collector::{Object, collect},
    lifecycle::{Delivery, Executor},
};

type Frame = [u64; 4];

#[repr(C)]
struct Carrier {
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
}

fn require(ok: bool) {
    if !ok {
        fail("Go diagnostic ABI")
    }
}

fn stack(address: u64, words: u64) -> *mut u64 {
    require(
        address.is_multiple_of(8) && address >= STACK && address <= STACK + STACK_BYTES - words * 8,
    );
    address as *mut u64
}

impl Carrier {
    fn tls(&self) -> u64 {
        (&raw const self.shadow).addr() as u64
    }

    fn shadow_slot(&self, index: usize) -> u64 {
        // SAFETY: Only the trusted ABI can publish this aligned stack record.
        // The current callback runs before the publishing function returns.
        unsafe { *stack(self.shadow, index as u64 + 1).add(index) }
    }

    fn invoke(&mut self, entry: u64, op: u64) -> u64 {
        require(self.shadow == 0 && self.suspended == 0);
        // SAFETY: The signed leaf has an RX entry and an exclusive guarded
        // stack. It borrows this boot CPU's carrier for synchronous callbacks.
        let status =
            unsafe { glenda_leaf_call(entry, STACK + STACK_BYTES, op, self as *mut Self as u64) };
        require(self.shadow == 0);
        status
    }

    fn lend(&mut self, parent: &mut Frame, child: &mut Frame) {
        self.parent = parent.as_mut_ptr() as u64;
        self.child = child.as_mut_ptr() as u64;
    }

    fn check_roots(&self, roots: &[u64]) {
        require(roots == [self.parameter]);
        // SAFETY: parameter is the interior pointer into run's live two-word
        // allocation. Its owner does not mutate the array during this call.
        let words = unsafe { core::slice::from_raw_parts((self.parameter - 8) as *const u64, 2) };
        let heap = [Object {
            base: self.parameter - 8,
            words,
            layout: Layout {
                bytes: 16,
                pointer_bytes: 0,
                bitmap: &[],
            },
        }];
        require(collect(&heap, roots, &mut [0], |_| fail("Go lost live root")) == Ok(0));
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
            let s = stack(b, n + 2);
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
                *stack(b, 1) = if c.available { c.channel } else { 0 };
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
            c.check_roots(&[c.shadow_slot(2)]);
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
    let out = stack(result, 2);
    // SAFETY: The generated resume's local result buffer contains u64, bool.
    unsafe {
        *out = c.channel;
        *out.add(1) = 1;
    }
    0
}

pub(super) fn run(image: &Image) {
    let pair = [0u64, 11];
    let parameter = pair.as_ptr().wrapping_add(1) as u64;
    let mut c = Carrier {
        gate,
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
    };
    let resume = c.invoke(image.entry, 0);
    require(
        c.registered
            && image.segments.iter().any(|s| {
                s.flags == 5 && (CODE + s.offset..CODE + s.offset + s.bytes).contains(&resume)
            }),
    );
    let mut pool = [[0; 4]; 2];
    let mut e = Executor::<1>::new(&mut pool, 1, resume).unwrap();
    e.bind_channel(deliver as *const () as u64).unwrap();
    for immediate in [true, false] {
        let task = e.spawn().unwrap();
        require(e.enter(task).unwrap().is_none());
        c.available = immediate;
        c.output = 0;
        let start = e
            .receive(task, parameter, |parent, child| {
                c.lend(parent, child);
                match c.invoke(image.entry, 1) {
                    0 if c.suspended == 0 => Some(c.output),
                    1 if c.published && c.suspended == c.parent => None,
                    _ => fail("Go start"),
                }
            })
            .unwrap();
        if immediate {
            require(start == Delivery::Complete(42) && !c.allocated);
            log(format_args!("GLENDA:GO_IMMEDIATE result={}", c.output));
        } else {
            let Delivery::Waiting(mut wait) = start else {
                fail("Go wait")
            };
            c.suspended = 0;
            require(!e.drain());
            log(format_args!("GLENDA:GO_SUSPEND frames=2 unload=busy"));
            for (ready, message) in [(false, 0), (true, 31)] {
                c.check_roots(e.roots(&mut [0]).unwrap());
                require(e.signal(wait, message).unwrap() && e.signal(wait, 99).is_err());
                let result = e
                    .resume_receive(task, |parent, child, value| {
                        c.lend(parent, child);
                        c.available = ready;
                        c.channel = value;
                        match c.invoke(image.entry, 2) {
                            1 if !c.released => None,
                            0 if c.released => Some(c.output),
                            _ => fail("Go resume"),
                        }
                    })
                    .unwrap();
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
    require(e.drain() && c.invoke(image.entry, 3) == 0);
    log(format_args!("GLENDA:GO_DRAIN"));
}
