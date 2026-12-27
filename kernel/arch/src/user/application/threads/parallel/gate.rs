//! MCS service admission. One preallocated node per online CPU. A
//! contender holds neither an execution lease nor a service-side lock.
//! A parked successor must see its predecessor finish sending the IPI
//! before entering the service or allowing its own CPU to go offline.
use core::{
    hint::spin_loop,
    marker::PhantomData,
    sync::atomic::{
        AtomicUsize,
        Ordering::{AcqRel, Acquire, Relaxed, Release},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Policy {
    Spin,
    Fifo,
    Park,
}

impl Policy {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Spin => "spin",
            Self::Fifo => "fifo",
            Self::Park => "park",
        }
    }
    pub(super) fn read(args: &str) -> Result<Option<Self>, &'static str> {
        let mut values = args
            .split_ascii_whitespace()
            .filter_map(|v| v.strip_prefix("glenda.native.service="));
        let policy = match values.next() {
            None => return Ok(None),
            Some("spin") => Self::Spin,
            Some("fifo") => Self::Fifo,
            Some("park") => Self::Park,
            _ => return Err("invalid Native service policy"),
        };
        if values.next().is_some() {
            return Err("duplicate Native service policy");
        }
        Ok(Some(policy))
    }
}

// next is written by exactly one successor while this node is in use.
const FREE: usize = usize::MAX;
const LAST: usize = FREE - 1;
const WAITING: usize = 0;
const PARKED: usize = 1;
const SENDING: usize = 2;
const OWNER: usize = 3;

#[repr(align(128))]
struct Node {
    next: AtomicUsize,
    state: AtomicUsize,
}
impl Node {
    const fn new() -> Self {
        Self {
            next: AtomicUsize::new(FREE),
            state: AtomicUsize::new(WAITING),
        }
    }

    fn wait(&self, park: bool, mut wait_irq: impl FnMut()) -> u64 {
        // Register before waiting. If the predecessor released already,
        // no interrupt is necessary. An unrelated interrupt never grants
        // admission. SENDING can only last for the local IPI submission.
        let mut waits = 0;
        if park
            && self
                .state
                .compare_exchange(WAITING, PARKED, AcqRel, Acquire)
                .is_ok()
        {
            while self.state.load(Acquire) == PARKED {
                waits += 1;
                wait_irq();
            }
        }
        while self.state.load(Acquire) != OWNER {
            spin_loop();
        }
        waits
    }

    fn handoff(&self, wake: impl FnOnce()) {
        match self
            .state
            .compare_exchange(WAITING, OWNER, Release, Acquire)
        {
            Ok(_) => (),
            Err(PARKED) => {
                self.state.store(SENDING, Release);
                wake();
                self.state.store(OWNER, Release);
            }
            Err(_) => unreachable!("duplicate Native service handoff"),
        }
    }
}

#[repr(align(128))]
pub(super) struct Queue<const N: usize> {
    tail: AtomicUsize,
    nodes: [Node; N],
}

pub(super) struct Turn<'a, const N: usize> {
    queue: &'a Queue<N>,
    cpu: usize,
    wake: fn(usize),
    // The node and its local interrupt state belong to this CPU.
    _local: PhantomData<*mut ()>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Counts {
    pub(super) contended: u64,
    pub(super) parked: u64,
    pub(super) waits: u64,
}

impl Counts {
    pub(super) const ZERO: Self = Self {
        contended: 0,
        parked: 0,
        waits: 0,
    };
}

impl<const N: usize> Queue<N> {
    pub(super) const fn new() -> Self {
        Self {
            tail: AtomicUsize::new(LAST),
            nodes: [const { Node::new() }; N],
        }
    }

    pub(super) fn enter<W>(
        &self,
        cpu: usize,
        park: bool,
        counts: &mut Counts,
        contend: impl FnOnce() -> W,
        wait: impl FnMut(),
        wake: fn(usize),
    ) -> Turn<'_, N> {
        let me = &self.nodes[cpu];
        assert_eq!(
            me.next.swap(LAST, Relaxed),
            FREE,
            "recursive Native service entry"
        );
        me.state.store(WAITING, Relaxed);
        // This swap orders the queue. With no predecessor it acquires
        // the last owner's release to tail. Otherwise the grant arrives
        // through this CPU's state after publishing the successor link.
        let previous = self.tail.swap(cpu, AcqRel);
        if previous != LAST {
            let _waiting = contend();
            self.nodes[previous].next.store(cpu, Release);
            counts.contended += 1;
            let waits = me.wait(park, wait);
            counts.parked += u64::from(waits != 0);
            counts.waits += waits;
        }
        Turn {
            queue: self,
            cpu,
            wake,
            _local: PhantomData,
        }
    }
}

impl<const N: usize> Drop for Turn<'_, N> {
    fn drop(&mut self) {
        let q = self.queue;
        let me = &q.nodes[self.cpu];
        let mut next = me.next.load(Acquire);
        if next == LAST
            && q.tail
                .compare_exchange(self.cpu, LAST, Release, Relaxed)
                .is_err()
        {
            // A successor has already exchanged tail and is about to
            // link itself. It cannot sleep before the release store.
            while next == LAST {
                spin_loop();
                next = me.next.load(Acquire);
            }
        }
        if next != LAST {
            q.nodes[next].handoff(|| (self.wake)(next));
        }
        me.next.store(FREE, Release);
    }
}
