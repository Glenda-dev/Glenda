//! Fixed scalar channels and registration queues for one executor generation.
//! The owner holds exclusive access to both tables for each entire operation.
//! Remote producers submit synchronized messages to that owner, never mutate
//! a registration directly. Return values identify late wakes only. For an
//! early event the owner checks Phase::Ready immediately after park.
//!
//! Queue order is registration serial, then source index. This adapter implements
//! nonblocking sends. A full channel leaves the value with its producer.

use super::{Branch, Error, Event, Executor, MAX_BRANCHES, Source, Task, Wait};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Receive(usize),
    Timer { deadline: u64 },
    Cancel,
}

impl Case {
    fn source(self) -> Source {
        match self {
            Self::Receive(_) => Source::Receive,
            Self::Timer { .. } => Source::Timer,
            Self::Cancel => Source::Cancellation,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Clock(u64),
    Cancel,
}

/// Opaque timer/cancellation registration. A channel ticket cannot signal
/// its own receive or bypass the queue via the low-level offer API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(Branch);

#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    Full(u64),
    Closed(u64),
    Rejected(Error, u64),
}

struct Channel<const K: usize> {
    data: [u64; K],
    head: usize,
    len: usize,
    closed: bool,
}

impl<const K: usize> Channel<K> {
    fn front(&self) -> Option<Event> {
        if self.len != 0 {
            Some(Event::Received(self.data[self.head]))
        } else {
            self.closed.then_some(Event::Closed)
        }
    }
}

#[derive(Clone, Copy)]
struct Registration {
    branch: Branch,
    case: Case,
}

/// N tasks, C channels, K buffered values per channel (zero for rendezvous).
/// Every task has space for a complete select. No partial registration can
/// exhaust a producer queue. All payloads are scalars, never Go pointers.
pub struct Channels<const N: usize, const C: usize, const K: usize> {
    generation: u64,
    serial: u64,
    order: [u64; N],
    channels: [Channel<K>; C],
    registrations: [[Option<Registration>; MAX_BRANCHES]; N],
}

impl<const N: usize, const C: usize, const K: usize> Channels<N, C, K> {
    pub fn new(e: &Executor<'_, N>) -> Self {
        Self {
            generation: e.function.generation,
            serial: 0,
            order: [0; N],
            channels: core::array::from_fn(|_| Channel {
                data: [0; K],
                head: 0,
                len: 0,
                closed: false,
            }),
            registrations: [[None; MAX_BRANCHES]; N],
        }
    }

    fn check(&self, e: &Executor<'_, N>) -> Result<(), Error> {
        if e.function.generation != self.generation || e.function.resume == 0 || e.faulted {
            return Err(Error::Stale);
        }
        Ok(())
    }

    /// Register all sources before testing buffered data or closure. If
    /// multiple channels are ready, the first case wins this deterministic
    /// adapter's poll. The owner supplies the poll order.
    pub fn register<const B: usize>(
        &mut self,
        e: &mut Executor<'_, N>,
        task: Task,
        parameter: u64,
        cases: [Case; B],
    ) -> Result<[Ticket; B], Error> {
        self.check_cases(e, &cases)?;
        let branches = e.prepare_select(task, parameter, cases.map(Case::source))?;
        self.publish(e, cases, branches).map(|(tickets, _)| tickets)
    }

    /// Adopt an existing LLGo pair without re-parking or replacing its wait.
    /// A buffered value or closed channel may immediately enqueue its owner.
    pub fn adopt_receive<const B: usize>(
        &mut self,
        e: &mut Executor<'_, N>,
        wait: Wait,
        cases: [Case; B],
    ) -> Result<([Ticket; B], Option<Task>), Error> {
        self.check_cases(e, &cases)?;
        let branches = e.adopt_selection(wait, cases.map(Case::source))?;
        self.publish(e, cases, branches)
    }

    fn check_cases(&self, e: &Executor<'_, N>, cases: &[Case]) -> Result<(), Error> {
        self.check(e)?;
        if self.serial == u64::MAX {
            return Err(Error::Capacity);
        }
        if cases
            .iter()
            .any(|c| matches!(c, Case::Receive(id) if *id >= C))
        {
            return Err(Error::State);
        }
        Ok(())
    }

    fn publish<const B: usize>(
        &mut self,
        e: &mut Executor<'_, N>,
        cases: [Case; B],
        branches: [Branch; B],
    ) -> Result<([Ticket; B], Option<Task>), Error> {
        // An older suspended receive may join after a newer registration.
        let task = branches[0].task();
        self.serial += 1;
        self.order[task.index] = self.serial;
        let mut wake = None;
        for (slot, (case, branch)) in self.registrations[task.index]
            .iter_mut()
            .zip(cases.into_iter().zip(branches))
        {
            *slot = Some(Registration { case, branch });
        }
        for (case, branch) in cases.into_iter().zip(branches) {
            if let Case::Receive(id) = case
                && let Some(event) = self.channels[id].front()
            {
                wake = self.commit(e, branch, event)?;
                if let Event::Received(_) = event {
                    let channel = &mut self.channels[id];
                    channel.data[channel.head] = 0;
                    channel.head = (channel.head + 1) % K;
                    channel.len -= 1;
                }
                break;
            }
        }
        Ok((branches.map(Ticket), wake))
    }

    fn first(&self, id: usize) -> Option<Branch> {
        self.registrations
            .iter()
            .flatten()
            .flatten()
            .filter(|r| r.case == Case::Receive(id))
            .map(|r| r.branch)
            .min_by_key(|b| (self.order[b.task().index], b.index))
    }

    fn commit(
        &mut self,
        e: &mut Executor<'_, N>,
        branch: Branch,
        event: Event,
    ) -> Result<Option<Task>, Error> {
        let task = branch.task();
        let mut enqueue = e.offer(branch, event)?;
        // No producer can interleave between accepting the offer and
        // detaching this entire row, including duplicate receive cases.
        let row = &mut self.registrations[task.index];
        row[branch.index as usize] = None;
        for other in row.iter_mut().filter_map(Option::take) {
            enqueue |= e.withdraw(other.branch)?;
        }
        Ok(enqueue.then_some(task))
    }

    /// Supply time from the trusted monotonic clock in the same units as
    /// the deadline. A premature tick leaves this registration pending.
    pub fn trigger(
        &mut self,
        e: &mut Executor<'_, N>,
        Ticket(branch): Ticket,
        trigger: Trigger,
    ) -> Result<Option<Task>, Error> {
        self.check(e)?;
        let r = self
            .registrations
            .get(branch.task().index)
            .ok_or(Error::Stale)?[branch.index as usize]
            .filter(|r| r.branch == branch)
            .ok_or(Error::Stale)?;
        let event = match (r.case, trigger) {
            (Case::Timer { deadline }, Trigger::Clock(now)) if now >= deadline => Event::Elapsed,
            (Case::Cancel, Trigger::Cancel) => Event::Cancelled,
            _ => return Err(Error::State),
        };
        self.commit(e, branch, event)
    }

    pub fn try_send(
        &mut self,
        e: &mut Executor<'_, N>,
        id: usize,
        value: u64,
    ) -> Result<Option<Task>, SendError> {
        let reject = |err| SendError::Rejected(err, value);
        self.check(e).map_err(reject)?;
        if self
            .channels
            .get(id)
            .ok_or_else(|| reject(Error::State))?
            .closed
        {
            return Err(SendError::Closed(value));
        }
        if let Some(branch) = self.first(id) {
            return self
                .commit(e, branch, Event::Received(value))
                .map_err(reject);
        }
        let channel = &mut self.channels[id];
        if channel.len == K {
            return Err(SendError::Full(value));
        }
        channel.data[(channel.head + channel.len) % K] = value;
        channel.len += 1;
        Ok(None)
    }

    /// A queued receiver and a buffered value cannot coexist. Buffered
    /// values remain readable after close. Return late wakes in FIFO order.
    pub fn close(
        &mut self,
        e: &mut Executor<'_, N>,
        id: usize,
    ) -> Result<[Option<Task>; N], Error> {
        self.check(e)?;
        let channel = self.channels.get_mut(id).ok_or(Error::State)?;
        if channel.closed {
            return Err(Error::State);
        }
        channel.closed = true;
        let mut wakes = [None; N];
        let mut count = 0;
        while let Some(branch) = self.first(id) {
            if let Some(task) = self.commit(e, branch, Event::Closed)? {
                wakes[count] = Some(task);
                count += 1;
            }
        }
        Ok(wakes)
    }
}

/// Small deterministic adapter diagnostic. The supplied generation belongs
/// to this isolated executor only. The scalar result is never a heap root.
#[cfg(test)]
fn exercise(generation: u64) -> Result<(), Error> {
    use super::Selected;
    use crate::lifecycle::Phase;
    use Case::{Cancel, Receive, Timer};
    use Event::{Cancelled, Closed, Elapsed, Received};
    let mut pool = [[0; 4]; 1];
    let mut e = Executor::<1>::new(&mut pool, generation, 8)?;
    let mut channels = Channels::<1, 1, 0>::new(&e);
    let task = e.spawn()?;
    e.enter(task)?;
    for (index, event) in [(0, Received(31)), (1, Elapsed), (2, Cancelled), (0, Closed)] {
        let [_, timer, cancel] =
            channels.register(&mut e, task, 0, [Receive(0), Timer { deadline: 5 }, Cancel])?;
        let early = event == Elapsed;
        if !early {
            e.park(task)?;
        }
        let wake = match event {
            Received(v) => channels.try_send(&mut e, 0, v).map_err(|_| Error::State)?,
            Elapsed => channels.trigger(&mut e, timer, Trigger::Clock(5))?,
            Cancelled => channels.trigger(&mut e, cancel, Trigger::Cancel)?,
            Closed => channels.close(&mut e, 0)?[0],
        };
        if early {
            e.park(task)?;
        }
        if wake != (!early).then_some(task)
            || channels.trigger(&mut e, cancel, Trigger::Cancel) != Err(Error::Stale)
            || e.phase(task)? != Phase::Ready
            || e.enter_select(task)? != (Selected { index, event })
            || e.complete(task)? != 0
        {
            return Err(Error::State);
        }
    }
    e.exit(task)?;
    e.retire()
}

#[cfg(test)]
mod tests {
    use super::super::Selected;
    use super::*;
    use crate::lifecycle::Phase;
    use Case::{Cancel, Receive, Timer};
    use Event::{Cancelled, Closed, Received};

    #[test]
    fn smoke() {
        exercise(1).unwrap();
    }

    #[test]
    fn buffered_close_preserves_order_through_wrap_and_backpressure() {
        let mut pool = [[0; 4]; 1];
        let mut e = Executor::<1>::new(&mut pool, 1, 8).unwrap();
        let mut q = Channels::<1, 1, 2>::new(&e);
        let task = e.spawn().unwrap();
        e.enter(task).unwrap();
        assert_eq!(q.try_send(&mut e, 0, 0), Ok(None));
        assert_eq!(q.try_send(&mut e, 0, 2), Ok(None));
        assert_eq!(q.try_send(&mut e, 0, 3), Err(SendError::Full(3)));
        for event in [Received(0), Received(2), Received(3), Closed, Closed] {
            if event == Received(2) {
                assert_eq!(q.try_send(&mut e, 0, 3), Ok(None));
                assert_eq!(q.close(&mut e, 0), Ok([None]));
                assert_eq!(q.close(&mut e, 0), Err(Error::State));
                assert_eq!(q.try_send(&mut e, 0, 4), Err(SendError::Closed(4)));
            }
            let [_, _, cancel] = q
                .register(&mut e, task, 8, [Receive(0), Receive(0), Cancel])
                .unwrap();
            assert_eq!(
                q.trigger(&mut e, cancel, Trigger::Cancel),
                Err(Error::Stale)
            );
            e.park(task).unwrap();
            assert_eq!(e.enter_select(task), Ok(Selected { index: 0, event }));
            e.complete(task).unwrap();
        }
        assert_eq!(q.channels[0].data, [0; 2]);
        e.exit(task).unwrap();
        e.retire().unwrap();
    }

    #[test]
    fn close_detaches_duplicates_and_wakes_in_registration_order() {
        let mut pool = [[0; 4]; 4];
        let mut e = Executor::<4>::new(&mut pool, 1, 8).unwrap();
        let mut q = Channels::<4, 2, 0>::new(&e);
        let [a, b, c, d] = core::array::from_fn(|_| e.spawn().unwrap());
        for task in [d, c, b, a] {
            e.enter(task).unwrap();
            q.register(&mut e, task, 8, [Receive(0), Receive(1), Receive(0)])
                .unwrap();
            if task != a {
                e.park(task).unwrap();
            }
        }
        assert_eq!(q.try_send(&mut e, 1, 7), Ok(Some(d)));
        assert_eq!(q.close(&mut e, 0), Ok([Some(c), Some(b), None, None]));
        assert_eq!(q.try_send(&mut e, 1, 8), Err(SendError::Full(8)));
        assert_eq!(e.phase(a), Ok(Phase::Preparing));
        e.park(a).unwrap();
        for task in [a, b, c, d] {
            let (index, event) = if task == d {
                (1, Received(7))
            } else {
                (0, Closed)
            };
            assert_eq!(e.enter_select(task), Ok(Selected { index, event }));
            e.complete(task).unwrap();
            e.exit(task).unwrap();
        }
        e.retire().unwrap();
    }

    #[test]
    fn cancellation_does_not_consume_a_racing_unbuffered_send() {
        let mut pool = [[0; 4]; 1];
        let mut e = Executor::<1>::new(&mut pool, 1, 8).unwrap();
        let mut q = Channels::<1, 1, 0>::new(&e);
        let task = e.spawn().unwrap();
        e.enter(task).unwrap();
        let [_, cancel] = q.register(&mut e, task, 8, [Receive(0), Cancel]).unwrap();
        assert_eq!(e.abort(task), Err(Error::State));
        e.park(task).unwrap();
        assert_eq!(e.retire(), Err(Error::State));
        assert_eq!(e.enter(task), Err(Error::State));
        assert_eq!(e.exit(task), Err(Error::State));
        assert_eq!(q.trigger(&mut e, cancel, Trigger::Cancel), Ok(Some(task)));
        assert_eq!(q.try_send(&mut e, 0, 42), Err(SendError::Full(42)));
        assert_eq!(q.close(&mut e, 0), Ok([None]));
        assert_eq!(e.enter_select(task).unwrap().event, Cancelled);
        e.complete(task).unwrap();
        e.exit(task).unwrap();
        e.retire().unwrap();
    }

    #[test]
    fn failed_admission_preserves_values_and_producers_cannot_replay() {
        let mut pool = [[0; 4]; 1];
        let mut e = Executor::<2>::new(&mut pool, 1, 8).unwrap();
        let mut q = Channels::<2, 2, 1>::new(&e);
        let a = e.spawn().unwrap();
        let b = e.spawn().unwrap();
        e.enter(a).unwrap();
        let cases = [Receive(0), Timer { deadline: 10 }, Cancel];
        let [rx, timer, cancel] = q.register(&mut e, a, 24, cases).unwrap();
        assert_eq!(
            q.trigger(&mut e, timer, Trigger::Clock(9)),
            Err(Error::State)
        );
        assert_eq!(q.trigger(&mut e, rx, Trigger::Cancel), Err(Error::State));
        e.park(a).unwrap();
        e.enter(b).unwrap();
        q.try_send(&mut e, 1, 42).unwrap();
        assert_eq!(
            q.register(&mut e, b, 8, [Receive(1), Receive(2)]),
            Err(Error::State)
        );
        assert_eq!(q.register(&mut e, b, 8, [Receive(1)]), Err(Error::Capacity));
        assert_eq!(q.channels[1].front(), Some(Received(42)));
        assert_eq!(q.trigger(&mut e, cancel, Trigger::Cancel), Ok(Some(a)));
        assert_eq!(q.try_send(&mut e, 0, 19), Ok(None));
        e.exit(b).unwrap();
        assert_eq!(e.enter_select(a).unwrap().event, Cancelled);
        e.complete(a).unwrap();
        q.register(&mut e, a, 8, cases).unwrap();
        assert_eq!(
            q.trigger(&mut e, timer, Trigger::Clock(10)),
            Err(Error::Stale)
        );
        e.park(a).unwrap();
        assert_eq!(e.enter_select(a).unwrap().event, Received(19));
        e.complete(a).unwrap();
        e.exit(a).unwrap();
        e.retire().unwrap();
        assert_eq!(
            q.try_send(&mut e, 0, 4),
            Err(SendError::Rejected(Error::Stale, 4))
        );
    }
}
