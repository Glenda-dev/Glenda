//! Single-executor Rust state for a pinned code instance. This is a narrow
//! adapter for the Receive layout checked by tools/llgo/check_frame.py.
//! The owner serializes events and supplies fresh instance generations.
//! The native adapter lends pool slots to a trusted generated entry. Its
//! caller owns the ABI boundary, shadow stack and per-carrier TLS.
mod pins;
mod receive;
pub mod select;
use super::{Error, Function, Layout};
pub use pins::{Callback, LayoutReader, ReceiveLayout};
pub use receive::Delivery;

const RECEIVE: Layout<'static> = Layout {
    bytes: 32,
    pointer_bytes: 32,
    bitmap: &[0x09],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Task {
    generation: u64,
    index: usize,
    serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    task: Task,
    serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Runnable,
    Running,
    Preparing,
    Suspended,
    Ready,
}

#[derive(Clone, Copy)]
struct Record {
    serial: u64,
    phase: Phase,
    root: u64,
    // Trusted copy prevents substitution of a sibling task’s child or parameter.
    receive: Option<(u64, u64)>,
    wait: u64,
    result: Option<u64>,
    selection: Option<select::Selection>,
}

/// The borrow keeps frame addresses stable even when the executor moves.
/// The frame pool must be disjoint from the managed heap. All nonzero
/// parameters are managed pointers. Wake results are scalar values only.
pub struct Executor<'a, const TASKS: usize> {
    function: Function<'static>,
    channel: Option<u64>,
    pins: pins::Pins,
    pool: &'a mut [[u64; 4]],
    tasks: [Option<Record>; TASKS],
    current: Option<Task>,
    staged: u64,
    serial: u64,
    draining: bool,
    faulted: bool,
}

impl<'a, const TASKS: usize> Executor<'a, TASKS> {
    /// Reserve an entire pool for one verified Receive entry. Success clears
    /// all storage. The loader retains the mapping until draining completes.
    pub fn new(pool: &'a mut [[u64; 4]], generation: u64, resume: u64) -> Result<Self, Error> {
        if generation == 0 || resume == 0 {
            return Err(Error::Stale);
        }
        pool.fill([0; 4]);
        Ok(Self {
            function: Function {
                generation,
                resume,
                states: &[1],
                layout: RECEIVE,
            },
            channel: None,
            pins: pins::Pins::default(),
            pool,
            tasks: [None; TASKS],
            current: None,
            staged: 0,
            serial: 0,
            draining: false,
            faulted: false,
        })
    }

    fn next_serial(&mut self) -> Result<u64, Error> {
        self.serial = self.serial.checked_add(1).ok_or(Error::Capacity)?;
        Ok(self.serial)
    }

    fn record(&self, task: Task) -> Result<&Record, Error> {
        if self.faulted {
            return Err(Error::State);
        }
        self.tasks
            .get(task.index)
            .and_then(Option::as_ref)
            .filter(|r| task.generation == self.function.generation && task.serial == r.serial)
            .ok_or(Error::Stale)
    }

    /// Read an admitted task's state. Exited task tokens are stale.
    pub fn phase(&self, task: Task) -> Result<Phase, Error> {
        Ok(self.record(task)?.phase)
    }

    /// Admit a new task unless draining or at capacity.
    pub fn spawn(&mut self) -> Result<Task, Error> {
        if self.draining || self.faulted {
            return Err(Error::State);
        }
        let index = self
            .tasks
            .iter()
            .position(Option::is_none)
            .ok_or(Error::Capacity)?;
        let serial = self.next_serial()?;
        self.tasks[index] = Some(Record {
            serial,
            phase: Phase::Runnable,
            root: 0,
            receive: None,
            wait: 0,
            result: None,
            selection: None,
        });
        Ok(Task {
            generation: self.function.generation,
            index,
            serial,
        })
    }

    fn index(&self, address: u64) -> Result<usize, Error> {
        let offset = address
            .checked_sub(self.pool.as_ptr().addr() as u64)
            .ok_or(Error::Pointer)?;
        if !offset.is_multiple_of(32) || offset / 32 >= self.pool.len() as u64 {
            return Err(Error::Pointer);
        }
        Ok((offset / 32) as usize)
    }

    // Follow Child only through the pool. The exact map has only one
    // additional pointer, at offset 24. A bounded walk rejects cycles.
    fn walk(&self, mut address: u64, mut root: impl FnMut(u64)) -> Result<Option<usize>, Error> {
        let mut last = None;
        for _ in 0..self.pool.len() {
            if address == 0 {
                break;
            }
            let index = self.index(address)?;
            let words = &self.pool[index];
            if Some(words[1]) == self.channel {
                if *words != [0, words[1], (1 << 32) | 1, 0] {
                    return Err(Error::State);
                }
                return Ok(Some(index));
            }
            let mut child = words[0] != 0;
            self.function
                .trace_checked(self.function.generation, words, 1, |ptr| {
                    if child {
                        child = false;
                    } else {
                        root(ptr);
                    }
                })?;
            last = Some(index);
            address = words[0];
        }
        if address != 0 {
            self.index(address)?;
            return Err(Error::State);
        }
        Ok(last)
    }

    /// Enter one task and consume its completion once. None means first entry.
    pub fn enter(&mut self, task: Task) -> Result<Option<u64>, Error> {
        let record = self.record(task)?;
        if record.receive.is_some() || record.selection.is_some() {
            return Err(Error::State);
        }
        self.enter_checked(task)
    }

    fn enter_checked(&mut self, task: Task) -> Result<Option<u64>, Error> {
        let mut record = *self.record(task)?;
        if self.current.is_some() || !matches!(record.phase, Phase::Runnable | Phase::Ready) {
            return Err(Error::State);
        }
        self.walk(record.root, |_| {})?;
        record.phase = Phase::Running;
        let result = record.result.take();
        self.tasks[task.index] = Some(record);
        self.current = Some(task);
        Ok(result)
    }

    fn active(&self, task: Task, phase: Phase) -> Result<Record, Error> {
        let record = *self.record(task)?;
        if self.current != Some(task) || record.phase != phase {
            return Err(Error::State);
        }
        Ok(record)
    }

    /// Register before submitting external work. The first signal wins.
    pub fn prepare(&mut self, task: Task) -> Result<Wait, Error> {
        let mut record = self.active(task, Phase::Running)?;
        record.wait = self.next_serial()?;
        record.phase = Phase::Preparing;
        self.tasks[task.index] = Some(record);
        Ok(Wait {
            task,
            serial: record.wait,
        })
    }

    /// Publish a parent over the staged child. Failure preserves the child
    /// and any early completion. The owner may retry or unwind with abort.
    pub fn stage(&mut self, task: Task, parameter: u64) -> Result<(), Error> {
        self.active(task, Phase::Preparing)?;
        let slot = self
            .pool
            .iter_mut()
            .find(|slot| **slot == [0; 4])
            .ok_or(Error::Capacity)?;
        *slot = [self.staged, self.function.resume, (1 << 32) | 1, parameter];
        self.staged = slot.as_ptr().addr() as u64;
        Ok(())
    }

    /// Attach staged frames below a retained chain before yielding.
    /// An early completion makes the task immediately eligible for entry.
    pub fn park(&mut self, task: Task) -> Result<(), Error> {
        let mut record = self.active(task, Phase::Preparing)?;
        if self.staged == 0 && record.root == 0 {
            return Err(Error::State);
        }
        self.walk(self.staged, |_| {})?;
        if let Some(leaf) = self.walk(record.root, |_| {})? {
            self.pool[leaf][0] = self.staged;
        } else {
            record.root = self.staged;
        }
        self.tasks[task.index] = Some(record);
        self.staged = 0;
        self.current = None;
        record.phase = if record.result.is_some() || record.selection.is_some_and(|s| s.ready()) {
            Phase::Ready
        } else {
            Phase::Suspended
        };
        self.tasks[task.index] = Some(record);
        Ok(())
    }

    /// Accept exactly one scalar result. True means enqueue now. For early
    /// results the executor checks the phase after park instead.
    pub fn signal(&mut self, wait: Wait, result: u64) -> Result<bool, Error> {
        let mut record = *self.record(wait.task)?;
        if record.wait != wait.serial
            || record.selection.is_some()
            || record.result.is_some()
            || !matches!(record.phase, Phase::Preparing | Phase::Suspended)
        {
            return Err(Error::Stale);
        }
        let enqueue = record.phase == Phase::Suspended;
        record.result = Some(result);
        if enqueue {
            record.phase = Phase::Ready;
        }
        self.tasks[wait.task.index] = Some(record);
        Ok(enqueue)
    }

    /// Copy managed roots at a safepoint, including the temporary chain.
    /// Discard the entire output on failure. The caller adds shadow stacks,
    /// globals and other external roots before invoking the collector.
    pub fn roots<'b>(&self, output: &'b mut [u64]) -> Result<&'b [u64], Error> {
        if self.faulted {
            return Err(Error::State);
        }
        let mut count = 0;
        let mut push = |ptr| {
            if let Some(slot) = output.get_mut(count) {
                *slot = ptr;
            }
            count += 1;
        };
        self.walk(self.staged, &mut push)?;
        for record in self.tasks.iter().flatten() {
            if record.receive.is_some() {
                self.receive_pair(record)?;
            }
            self.walk(record.root, &mut push)?;
        }
        output.get(..count).ok_or(Error::Capacity)
    }

    /// After result delivery and defers, unlink the innermost completed
    /// frame before making storage available. Return its saved parameter.
    pub fn complete(&mut self, task: Task) -> Result<u64, Error> {
        let mut record = self.active(task, Phase::Running)?;
        let leaf = self.walk(record.root, |_| {})?.ok_or(Error::State)?;
        let address = self.pool[leaf].as_ptr().addr() as u64;
        if record.root == address {
            record.root = 0;
            self.tasks[task.index] = Some(record);
        } else {
            let parent = self
                .pool
                .iter_mut()
                .find(|slot| slot[0] == address)
                .ok_or(Error::State)?;
            parent[0] = 0;
        }
        let parameter = self.pool[leaf][3];
        self.pool[leaf] = [0; 4];
        Ok(parameter)
    }

    /// Discard uncommitted frames after external work is settled. The
    /// caller receives any latched result and retains the previous chain.
    pub fn abort(&mut self, task: Task) -> Result<Option<u64>, Error> {
        let mut record = self.active(task, Phase::Preparing)?;
        if record.selection.is_some() {
            return Err(Error::State);
        }
        self.walk(self.staged, |_| {})?;
        while self.staged != 0 {
            let index = self.index(self.staged)?;
            self.staged = self.pool[index][0];
            self.pool[index] = [0; 4];
        }
        record.phase = Phase::Running;
        let result = record.result.take();
        self.tasks[task.index] = Some(record);
        Ok(result)
    }

    /// Retire a running task after all frames have completed.
    pub fn exit(&mut self, task: Task) -> Result<(), Error> {
        if self.active(task, Phase::Running)?.root != 0 {
            return Err(Error::State);
        }
        self.current = None;
        self.tasks[task.index] = None;
        Ok(())
    }

    /// Permanently close admission. False leaves the instance pinned for
    /// draining. This covers tasks and registered Receive readers and
    /// callbacks. The loader remains responsible for other external leases.
    pub fn drain(&mut self) -> bool {
        self.draining = true;
        self.tasks_drained() && self.pins.empty()
    }

    /// A stopped owner's task-only check. External registrations may still
    /// be live. Only a successful retire permits detaching the instance.
    pub fn tasks_drained(&self) -> bool {
        !self.faulted
            && self.tasks.iter().all(Option::is_none)
            && self.current.is_none()
            && self.staged == 0
            && self.pool.iter().all(|slot| *slot == [0; 4])
    }

    /// Close admission and detach both dispatch entries only after every
    /// frame, task, registered reader and callback has drained.
    /// A busy instance retains its entries so existing work can finish.
    pub fn retire(&mut self) -> Result<(), Error> {
        if self.function.resume == 0 {
            return Err(Error::Stale);
        }
        if !self.drain() {
            return Err(Error::State);
        }
        self.channel = None;
        self.function.resume = 0;
        Ok(())
    }
}

/// Boot check for the Rust executor and reference collector. Code and heap
/// addresses are test identities. Only the pool holds actual frame addresses.
pub fn exercise() -> Result<(), &'static str> {
    run().map_err(|error| match error {
        Error::Pointer => "go frame pointer",
        Error::Layout => "go frame layout",
        Error::Flags => "go frame flags",
        Error::State => "go task lifecycle",
        Error::Stale => "go stale instance",
        Error::Capacity => "go frame capacity",
    })
}

fn check_heap(executor: &Executor<'_, 2>, expected_dead: u64) -> Result<(), Error> {
    use super::collector::{Object, collect};
    let layout = Layout {
        bytes: 8,
        pointer_bytes: 8,
        bitmap: &[1],
    };
    let heap = [
        Object {
            base: 8,
            words: &[16],
            layout,
        },
        Object {
            base: 16,
            words: &[0],
            layout,
        },
        Object {
            base: 24,
            words: &[0],
            layout,
        },
    ];
    let mut dead = 0;
    collect(&heap, executor.roots(&mut [0; 2])?, &mut [0; 3], |base| {
        dead |= 1 << (base / 8);
    })?;
    if dead != expected_dead {
        return Err(Error::Pointer);
    }
    Ok(())
}

fn run() -> Result<(), Error> {
    let mut pool = [[0; 4]; 2];
    let mut executor = Executor::<2>::new(&mut pool, 1, 0x1000)?;
    let task = executor.spawn()?;
    executor.enter(task)?;
    let first = executor.prepare(task)?;
    executor.stage(task, 9)?;
    check_heap(&executor, 0b1000)?;
    executor.stage(task, 24)?;
    if executor.stage(task, 0) != Err(Error::Capacity) || executor.signal(first, 42)? {
        return Err(Error::State);
    }
    executor.park(task)?;
    check_heap(&executor, 0)?;
    if executor.drain() || executor.enter(task)? != Some(42) || executor.complete(task)? != 9 {
        return Err(Error::State);
    }
    let second = executor.prepare(task)?;
    executor.stage(task, 16)?;
    executor.park(task)?;
    check_heap(&executor, 0b0010)?;
    if executor.signal(first, 0) != Err(Error::Stale)
        || !executor.signal(second, 7)?
        || executor.signal(second, 8) != Err(Error::Stale)
        || executor.enter(task)? != Some(7)
        || executor.complete(task)? != 16
        || executor.complete(task)? != 24
    {
        return Err(Error::State);
    }
    executor.exit(task)?;
    check_heap(&executor, 0b1110)?;
    if !executor.drain() {
        return Err(Error::State);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_path() {
        exercise().unwrap();
    }

    #[test]
    fn capacity_abort_and_slot_reuse() {
        let mut pool = [[0; 4]; 4];
        let mut e = Executor::<2>::new(&mut pool, 1, 8).unwrap();
        let a = e.spawn().unwrap();
        let mut b = e.spawn().unwrap();
        assert_eq!(e.spawn(), Err(Error::Capacity));
        e.enter(a).unwrap();
        assert_eq!(e.enter(b), Err(Error::State));
        let ticket = e.prepare(a).unwrap();
        e.stage(a, 88).unwrap();
        e.park(a).unwrap();
        for _ in 0..1024 {
            e.enter(b).unwrap();
            let wait = e.prepare(b).unwrap();
            for ptr in [16, 24, 32] {
                e.stage(b, ptr).unwrap();
            }
            assert_eq!(e.stage(b, 40), Err(Error::Capacity));
            assert_eq!(e.roots(&mut [0; 3]), Err(Error::Capacity));
            assert_eq!(e.roots(&mut [0; 4]).unwrap(), &[32, 24, 16, 88]);
            assert!(!e.signal(wait, 99).unwrap());
            assert_eq!(e.abort(b), Ok(Some(99)));
            assert_eq!(e.signal(wait, 42), Err(Error::Stale));
            let retry = e.prepare(b).unwrap();
            e.stage(b, 0).unwrap();
            e.park(b).unwrap();
            assert!(e.signal(retry, 0).unwrap());
            e.enter(b).unwrap();
            assert_eq!(e.exit(b), Err(Error::State));
            assert_eq!(e.complete(b), Ok(0));
            e.exit(b).unwrap();
            assert_eq!(e.phase(b), Err(Error::Stale));
            let fresh = e.spawn().unwrap();
            assert_ne!(fresh, b);
            b = fresh;
        }
        assert!(!e.drain());
        assert_eq!(e.spawn(), Err(Error::State));
        e.enter(b).unwrap();
        e.exit(b).unwrap();
        e.signal(ticket, 0).unwrap();
        e.enter(a).unwrap();
        e.complete(a).unwrap();
        e.exit(a).unwrap();
        assert!(e.drain());
    }

    #[test]
    fn reject_corrupt_chain_before_resume() {
        let mut pool = [[0; 4]; 1];
        let mut e = Executor::<1>::new(&mut pool, 1, 8).unwrap();
        let task = e.spawn().unwrap();
        e.enter(task).unwrap();
        let w = e.prepare(task).unwrap();
        e.stage(task, 24).unwrap();
        e.park(task).unwrap();
        e.signal(w, 2).unwrap();
        let address = e.pool.as_ptr().addr() as u64;
        let original = e.pool[0];
        for (slot, value, error) in [
            (0, address, Error::State),
            (0, address + 8, Error::Pointer),
            (0, address + 32, Error::Pointer),
            (1, 9, Error::Stale),
            (2, 1, Error::Flags),
            (2, 3 << 32 | 1, Error::Flags),
            (2, 1 << 32 | 2, Error::State),
        ] {
            e.pool[0][slot] = value;
            assert_eq!(e.enter(task), Err(error));
            assert_eq!(e.phase(task), Ok(Phase::Ready));
            e.pool[0] = original;
        }
        assert_eq!(e.enter(task), Ok(Some(2)));
    }

    #[test]
    fn reload_and_exhaustion_never_replay_events() {
        let mut pool = [[0; 4]; 1];
        let mut stale = None;
        for generation in 1..128 {
            let mut e = Executor::<1>::new(&mut pool, generation, 8).unwrap();
            let task = e.spawn().unwrap();
            e.enter(task).unwrap();
            let wait = e.prepare(task).unwrap();
            if let Some(old) = stale {
                assert_eq!(e.signal(old, 7), Err(Error::Stale));
            }
            e.stage(task, 8).unwrap();
            e.park(task).unwrap();
            e.signal(wait, 0).unwrap();
            e.enter(task).unwrap();
            e.serial = u64::MAX;
            assert_eq!(e.prepare(task), Err(Error::Capacity));
            e.complete(task).unwrap();
            e.exit(task).unwrap();
            assert_eq!(e.spawn(), Err(Error::Capacity));
            assert!(e.drain());
            stale = Some(wait);
        }
    }
}
