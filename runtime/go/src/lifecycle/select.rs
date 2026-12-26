//! One scalar select per waiting G. The executor owner serializes producer
//! events and park under the same exclusion as ordinary waits. Cross-CPU
//! adapters must publish and acquire events through synchronized queues.
//! Tickets contain no managed pointers. A channel offer is tentative until
//! it wins, so losing sends must retain their value.

pub mod channel;

use super::{Error, Executor, Phase, Task, Wait};

pub const MAX_BRANCHES: usize = u8::BITS as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Receive,
    Timer,
    Cancellation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Received(u64),
    Closed,
    Elapsed,
    Cancelled,
}

impl Event {
    fn source(self) -> Source {
        match self {
            Self::Received(_) | Self::Closed => Source::Receive,
            Self::Elapsed => Source::Timer,
            Self::Cancelled => Source::Cancellation,
        }
    }
}

/// Give each producer only its own registration. Several channels may
/// participate, including repeated cases for the same channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Branch {
    wait: Wait,
    index: u8,
    source: Source,
}

impl Branch {
    pub fn task(self) -> Task {
        self.wait.task
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selected {
    pub index: usize,
    pub event: Event,
}

#[derive(Clone, Copy)]
pub(super) struct Selection {
    pending: u8,
    winner: Option<Selected>,
}

impl Selection {
    fn new(count: usize) -> Result<Self, Error> {
        if count == 0 {
            return Err(Error::State);
        }
        if count > MAX_BRANCHES {
            return Err(Error::Capacity);
        }
        Ok(Self {
            pending: u8::MAX >> (MAX_BRANCHES - count),
            winner: None,
        })
    }

    // A consumed cancellation retains ownership of the pair until the
    // runtime destroys it. Neither signal nor a new election may take it.
    pub(super) fn retiring(self) -> bool {
        self.pending == 0 && self.winner.is_none()
    }

    pub(super) fn ready(self) -> bool {
        self.pending == 0 && self.winner.is_some()
    }
}

impl<const N: usize> Executor<'_, N> {
    /// Reserve the whole select and its continuation before any producer
    /// sees a ticket. The adapter must reserve external queue space first.
    /// After publication it must park, even if the winner arrived early.
    pub fn prepare_select<const B: usize>(
        &mut self,
        task: Task,
        parameter: u64,
        sources: [Source; B],
    ) -> Result<[Branch; B], Error> {
        if self.draining {
            return Err(Error::State);
        }
        let selection = Selection::new(B)?;
        let record = self.active(task, Phase::Running)?;
        self.walk(record.root, |_| {})?;
        let wait = self.prepare(task)?;
        if let Err(error) = self.stage(task, parameter) {
            self.abort(task)?;
            return Err(error);
        }
        self.attach_selection(wait, sources, selection)
    }

    fn attach_selection<const B: usize>(
        &mut self,
        wait: Wait,
        sources: [Source; B],
        selection: Selection,
    ) -> Result<[Branch; B], Error> {
        let record = self.tasks[wait.task.index].as_mut().ok_or(Error::Stale)?;
        record.selection = Some(selection);
        Ok(core::array::from_fn(|i| Branch {
            wait,
            index: i as u8,
            source: sources[i],
        }))
    }

    fn adopt_selection<const B: usize>(
        &mut self,
        wait: Wait,
        sources: [Source; B],
    ) -> Result<[Branch; B], Error> {
        if self.draining {
            return Err(Error::State);
        }
        let selection = Selection::new(B)?;
        let record = self.record(wait.task)?;
        if record.wait != wait.serial
            || record.phase != Phase::Suspended
            || record.selection.is_some()
            || record.result.is_some()
        {
            return Err(Error::Stale);
        }
        self.receive_pair(record)?;
        self.attach_selection(wait, sources, selection)
    }

    /// Keep the generated pair parked until all producer registrations
    /// have been detached. Only data and closure enable resume_receive.
    /// For cancellation or timeout the owner must retire_cancelled_receive.
    pub fn take_selected_receive(&mut self, wait: Wait) -> Result<Selected, Error> {
        let mut record = *self.record(wait.task)?;
        if record.wait != wait.serial || record.phase != Phase::Ready {
            return Err(Error::Stale);
        }
        let selection = record.selection.as_mut().ok_or(Error::Stale)?;
        if !selection.ready() {
            return Err(Error::State);
        }
        let winner = selection.winner.take().ok_or(Error::State)?;
        self.receive_pair(&record)?;
        record.result = match winner.event {
            Event::Received(value) => Some(value),
            Event::Closed => Some(0),
            Event::Cancelled | Event::Elapsed => None,
        };
        if record.result.is_some() {
            record.selection = None;
        } else {
            record.phase = Phase::Suspended;
        }
        self.tasks[wait.task.index] = Some(record);
        Ok(winner)
    }

    /// Success commits this producer's event and retires its registration.
    /// True means enqueue the task now. False still commits the event, but
    /// park or the final withdrawal will make the task eligible.
    pub fn offer(&mut self, branch: Branch, event: Event) -> Result<bool, Error> {
        if event.source() != branch.source {
            return Err(Error::State);
        }
        self.retire_branch(branch, Some(event))
    }

    /// Acknowledge removal from a losing producer's queue after a winner
    /// commits. Only the final withdrawal can enqueue a suspended G.
    pub fn withdraw(&mut self, branch: Branch) -> Result<bool, Error> {
        self.retire_branch(branch, None)
    }

    fn retire_branch(&mut self, branch: Branch, event: Option<Event>) -> Result<bool, Error> {
        let task = branch.task();
        let mut record = *self.record(task)?;
        let selection = record.selection.as_mut().ok_or(Error::Stale)?;
        let bit = 1 << branch.index;
        if record.wait != branch.wait.serial
            || !matches!(record.phase, Phase::Preparing | Phase::Suspended)
            || selection.pending & bit == 0
        {
            return Err(Error::Stale);
        }
        match (selection.winner, event) {
            (None, Some(event)) => {
                selection.winner = Some(Selected {
                    index: branch.index.into(),
                    event,
                })
            }
            (Some(_), None) => {} // A losing producer has unlinked its registration.
            _ => return Err(Error::Stale),
        }
        selection.pending &= !bit;
        let enqueue = selection.ready() && record.phase == Phase::Suspended;
        if enqueue {
            record.phase = Phase::Ready;
        }
        self.tasks[task.index] = Some(record);
        Ok(enqueue)
    }

    /// Consume the winning branch once, after every registration is gone.
    pub fn enter_select(&mut self, task: Task) -> Result<Selected, Error> {
        let record = self.record(task)?;
        if record.receive.is_some() {
            return Err(Error::State);
        }
        let selection = record.selection.ok_or(Error::State)?;
        if !selection.ready() {
            return Err(Error::State);
        }
        let winner = selection.winner.ok_or(Error::State)?;
        self.enter_checked(task)?;
        self.tasks[task.index]
            .as_mut()
            .ok_or(Error::Stale)?
            .selection = None;
        Ok(winner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Event::*;
    use Source::*;

    // Try every winner, every order of losing acknowledgements, and each
    // possible position of park among the three producer operations.
    #[test]
    fn one_commit_and_one_wakeup_across_park() {
        for (winner, event) in [(0, Received(0)), (0, Closed), (1, Elapsed), (2, Cancelled)] {
            for reverse in [false, true] {
                for park_at in 0..=3 {
                    let mut pool = [[0; 4]; 1];
                    let mut e = Executor::<1>::new(&mut pool, 1, 8).unwrap();
                    let task = e.spawn().unwrap();
                    e.enter(task).unwrap();
                    let branches = e
                        .prepare_select(task, 24, [Receive, Timer, Cancellation])
                        .unwrap();
                    let mut losers = [(winner + 1) % 3, (winner + 2) % 3];
                    if reverse {
                        losers.reverse();
                    }
                    let chosen = branches[winner];
                    assert_eq!(e.withdraw(chosen), Err(Error::Stale));
                    for step in 0..=3 {
                        if step == park_at {
                            e.park(task).unwrap();
                        }
                        assert_eq!(e.roots(&mut [0]).unwrap(), &[24]);
                        if step == 3 {
                            break;
                        }
                        assert_eq!(e.enter_select(task), Err(Error::State));
                        if step == 0 {
                            assert_eq!(e.offer(chosen, event), Ok(false));
                            for (b, other) in
                                branches.into_iter().zip([Received(42), Elapsed, Cancelled])
                            {
                                assert_eq!(e.offer(b, other), Err(Error::Stale));
                            }
                            assert_eq!(e.withdraw(chosen), Err(Error::Stale));
                        } else {
                            let loser = branches[losers[step - 1]];
                            assert_eq!(e.withdraw(loser), Ok(step == 2 && park_at <= step));
                            assert_eq!(e.withdraw(loser), Err(Error::Stale));
                        }
                    }
                    assert_eq!(e.phase(task), Ok(Phase::Ready));
                    assert_eq!(e.enter(task), Err(Error::State));
                    assert_eq!(
                        e.enter_select(task),
                        Ok(Selected {
                            index: winner,
                            event
                        })
                    );
                    assert_eq!(e.enter_select(task), Err(Error::State));
                    assert_eq!(e.complete(task), Ok(24));
                    e.exit(task).unwrap();
                    e.retire().unwrap();
                }
            }
        }
    }

    #[test]
    fn outstanding_loser_pins_wait_and_blocks_unload() {
        let mut pool = [[0; 4]; 1];
        let mut e = Executor::<1>::new(&mut pool, 1, 8).unwrap();
        let task = e.spawn().unwrap();
        e.enter(task).unwrap();
        let [a, b] = e.prepare_select(task, 16, [Receive, Receive]).unwrap();
        assert_eq!(e.offer(b, Cancelled), Err(Error::State));
        assert_eq!(e.signal(a.wait, 42), Err(Error::Stale));
        assert_eq!(e.offer(b, Received(u64::MAX)), Ok(false));
        assert_eq!(e.abort(task), Err(Error::State));
        assert_eq!(e.prepare(task), Err(Error::State));
        e.park(task).unwrap();
        assert_eq!(e.phase(task), Ok(Phase::Suspended));
        assert_eq!(e.retire_cancelled_receive(a.wait), Err(Error::State));
        assert_eq!(e.retire(), Err(Error::State));
        assert_eq!(e.spawn(), Err(Error::State));
        assert_eq!(e.offer(a, Closed), Err(Error::Stale));
        assert_eq!(e.withdraw(a), Ok(true));
        assert_eq!(e.retire(), Err(Error::State));
        assert_eq!(
            e.enter_select(task),
            Ok(Selected {
                index: 1,
                event: Received(u64::MAX)
            })
        );
        assert_eq!(e.prepare_select(task, 16, [Timer]), Err(Error::State));
        assert_eq!(e.complete(task), Ok(16));
        e.exit(task).unwrap();
        e.retire().unwrap();
    }

    #[test]
    fn registration_failure_never_publishes_a_partial_wait() {
        let mut pool = [[0; 4]; 1];
        let mut e = Executor::<1>::new(&mut pool, 1, 8).unwrap();
        let task = e.spawn().unwrap();
        e.enter(task).unwrap();
        assert_eq!(e.prepare_select(task, 8, []), Err(Error::State));
        assert_eq!(
            e.prepare_select(task, 8, [Timer; MAX_BRANCHES + 1]),
            Err(Error::Capacity)
        );
        let tickets = e.prepare_select(task, 8, [Timer; MAX_BRANCHES]).unwrap();
        e.park(task).unwrap();
        assert_eq!(e.offer(tickets[7], Elapsed), Ok(false));
        for (i, ticket) in tickets[..7].iter().enumerate() {
            assert_eq!(e.withdraw(*ticket), Ok(i == 6));
        }
        assert_eq!(e.enter_select(task).unwrap().index, 7);
        assert_eq!(e.prepare_select(task, 16, [Receive]), Err(Error::Capacity));
        assert_eq!(e.phase(task), Ok(Phase::Running));
        assert_eq!(e.roots(&mut [0]).unwrap(), &[8]);
        assert_eq!(e.complete(task), Ok(8));
        e.serial = u64::MAX;
        assert_eq!(e.prepare_select(task, 16, [Timer]), Err(Error::Capacity));
        e.exit(task).unwrap();
        e.retire().unwrap();
    }

    #[test]
    fn channel_sender_runs_while_receiver_is_parked() {
        let mut pool = [[0; 4]; 1];
        let mut old = None;
        for generation in 1..=2 {
            let mut e = Executor::<2>::new(&mut pool, generation, 8).unwrap();
            let receiver = e.spawn().unwrap();
            let sender = e.spawn().unwrap();
            e.enter(receiver).unwrap();
            let [branch] = e.prepare_select(receiver, 8, [Receive]).unwrap();
            e.park(receiver).unwrap();
            e.enter(sender).unwrap();
            if let Some(ticket) = old {
                // Same task index, task serial and wait serial after reload.
                assert_eq!(e.offer(ticket, Closed), Err(Error::Stale));
            }
            assert_eq!(e.offer(branch, Received(42)), Ok(true));
            assert_eq!(e.offer(branch, Closed), Err(Error::Stale));
            assert_eq!(e.enter_select(receiver), Err(Error::State));
            e.exit(sender).unwrap();
            assert_eq!(e.enter_select(receiver).unwrap().event, Received(42));
            e.complete(receiver).unwrap();
            e.exit(receiver).unwrap();
            e.retire().unwrap();
            old = Some(branch);
        }
    }

    #[test]
    fn old_producers_cannot_complete_or_withdraw_reused_waits() {
        let mut pool = [[0; 4]; 1];
        let mut stale = None;
        for generation in 1..=2 {
            let mut e = Executor::<1>::new(&mut pool, generation, 8).unwrap();
            for _ in 0..2 {
                let task = e.spawn().unwrap();
                e.enter(task).unwrap();
                for _ in 0..2 {
                    let [a, b] = e.prepare_select(task, 8, [Receive, Cancellation]).unwrap();
                    e.park(task).unwrap();
                    if let Some(old) = stale {
                        assert_eq!(e.offer(old, Closed), Err(Error::Stale));
                    }
                    assert_eq!(e.offer(b, Cancelled), Ok(false));
                    if let Some(old) = stale {
                        assert_eq!(e.withdraw(old), Err(Error::Stale));
                    }
                    assert_eq!(e.withdraw(a), Ok(true));
                    assert_eq!(e.enter_select(task).unwrap().event, Cancelled);
                    e.complete(task).unwrap();
                    stale = Some(a);
                }
                e.exit(task).unwrap();
            }
            e.retire().unwrap();
        }
    }
}
