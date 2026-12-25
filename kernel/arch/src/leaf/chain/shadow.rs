//! One stopped native mutator. Only the reviewed C entry lends a two-word
//! shadow record. The scalar Go handlers do not publish a Go stack map.
use super::{COUNT, Root, log, require};
use core::sync::atomic::{AtomicPtr, Ordering};
use glenda_go_runtime::{
    Error, Layout,
    heap::{Allocation, Heap},
};

const MAP: Layout<'static> = Layout {
    bytes: 16,
    pointer_bytes: 8,
    bitmap: &[1],
};
const SLOTS: usize = COUNT * 2 + 1;
static OWNER: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());

#[derive(Clone, Copy)]
struct Pair {
    slot: u64,
    node: Allocation,
    child: Allocation,
}

struct Probe<'a> {
    heap: Heap<'a, SLOTS, 2>,
    frames: [Option<Pair>; COUNT],
    entered: usize,
    observed: usize,
    returned: usize,
    retired: usize,
}

/// The boot stack and heap loan outlive both execution grants and the
/// final revocation. Only the boot CPU runs the signed diagnostic.
pub(super) fn run(f: impl FnOnce() -> Result<(), &'static str>) -> Result<(), &'static str> {
    scoped(None, f)
}

// The paused owner remains opaque. Only the active 040A stack may lend
// roots to this scanner and every contender call must retire all of them.
pub(super) fn scoped(
    rival: Option<usize>,
    f: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let mut span = [[0; 2]; SLOTS];
    let mut probe = Probe {
        heap: Heap::new(&mut span, 1).unwrap(),
        frames: [None; COUNT],
        entered: 0,
        observed: 0,
        returned: 0,
        retired: 0,
    };
    let ptr = core::ptr::from_mut(&mut probe).cast();
    let saved = OWNER.swap(ptr, Ordering::AcqRel);
    require(saved.is_null() == rival.is_none());
    let result = f();
    require(OWNER.swap(saved, Ordering::AcqRel) == ptr);
    result?;
    if let Some(n) = rival {
        require(
            probe.entered == n
                && probe.observed == n
                && probe.returned == n
                && probe.retired == 0
                && probe.heap.live_count() == 0
                && probe.frames.iter().all(Option::is_none),
        );
        return Ok(());
    }
    require(
        probe.entered == 28
            && probe.observed == 28
            && probe.returned == 24
            && probe.retired == COUNT
            && probe.heap.live_count() == 0
            && probe.frames.iter().all(Option::is_none),
    );
    log(format_args!(
        "GLENDA:CHAIN_STW entry={} body={} exit={} retired={} live=0",
        probe.entered, probe.observed, probe.returned, probe.retired
    ));
    Ok(())
}

fn stopped(f: impl FnOnce(&mut Probe<'_>)) {
    let ptr = OWNER.swap(core::ptr::null_mut(), Ordering::AcqRel);
    require(!ptr.is_null());
    // SAFETY: The synchronous owner above is still resident. No alias
    // escapes this call, including across an IRQ stop or module entry.
    f(unsafe { &mut *ptr.cast::<Probe<'_>>() });
    require(OWNER.swap(ptr, Ordering::AcqRel).is_null());
}

impl Probe<'_> {
    fn scan(&mut self, depth: usize, expected: usize) {
        let mut roots = [0; COUNT];
        for (role, pair) in self.frames.iter().enumerate() {
            require(pair.is_some() == (role < depth));
            if let Some(p) = pair {
                // SAFETY: This slot was checked at registration. Its C
                // frame is stopped in the current root until exit.
                let words = unsafe { (p.slot as *const [u64; 2]).read_volatile() };
                MAP.trace(&words, |v| {
                    require(roots[role] == 0);
                    roots[role] = v;
                })
                .unwrap();
                require(self.heap.address(p.node) == Ok(roots[role]));
            }
        }
        require(
            self.heap.sweep(&roots[..depth]) == Ok(expected) && self.heap.live_count() == 2 * depth,
        );
        for (role, p) in self.frames.iter().flatten().enumerate() {
            require(
                self.heap.read(p.node)
                    == Ok([self.heap.address(p.child).unwrap(), role as u64 + 1])
                    && self.heap.read(p.child) == Ok([0, p.slot]),
            );
        }
    }
    fn stale(&self, p: Pair) {
        require(
            self.heap.read(p.node) == Err(Error::Stale)
                && self.heap.read(p.child) == Err(Error::Stale),
        );
    }
}

pub(super) fn enter(root: Root, role: usize, slot: u64, sp: u64) {
    stopped(|p| {
        let limit = if role == 0 {
            root.top
        } else {
            p.frames[role - 1].unwrap().slot
        };
        require(
            p.frames[role].is_none()
                && slot.is_multiple_of(8)
                && slot > sp
                && slot >= root.lower
                && slot.checked_add(16).is_some_and(|end| end <= limit),
        );
        let node = p.heap.allocate(MAP).unwrap();
        let child = p.heap.allocate(MAP).unwrap();
        let garbage = p.heap.allocate(MAP).unwrap();
        p.heap.link(node, 0, Some(child)).unwrap();
        p.heap.scalar(node, 1, role as u64 + 1).unwrap();
        p.heap.scalar(child, 1, slot).unwrap();
        // SAFETY: The signed C entry supplies its own aligned, writable
        // two-word local. The second word must never be treated as a root.
        unsafe {
            let raw = slot as *mut [u64; 2];
            require(raw.read_volatile() == [0; 2]);
            raw.write_volatile([
                p.heap.address(node).unwrap(),
                p.heap.address(garbage).unwrap(),
            ]);
        }
        p.frames[role] = Some(Pair { slot, node, child });
        p.scan(role + 1, 1);
        require(p.heap.read(garbage) == Err(Error::Stale));
        p.entered += 1;
    });
}

pub(super) fn body(role: usize) {
    stopped(|p| {
        p.scan(role + 1, 0);
        p.observed += 1;
    });
}

pub(super) fn exit(role: usize, slot: u64) {
    stopped(|p| {
        let old = p.frames[role].take().unwrap();
        require(old.slot == slot);
        // SAFETY: The C entry has not yet returned and lends the same slot.
        unsafe { (slot as *mut [u64; 2]).write_volatile([0; 2]) };
        p.scan(role, 2);
        p.stale(old);
        p.returned += 1;
    });
}

/// Off-stack cleanup. Discard the registry before tracing, without ever
/// dereferencing the retired carrier's stack addresses in the boot root.
pub(super) fn revoke() {
    stopped(|p| {
        let old = core::mem::take(&mut p.frames);
        require(old.iter().all(Option::is_some));
        p.scan(0, 2 * COUNT);
        for pair in old.into_iter().flatten() {
            p.stale(pair);
            p.retired += 1;
        }
    });
}
