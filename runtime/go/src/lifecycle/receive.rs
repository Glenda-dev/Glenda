//! Single-sender scalar receive adapter for the checked NewGen ABI.
//! The caller must use a pinned, verified entry and never retain the lent
//! slots after a call. A malformed return is fatal to the instance.
use super::{Error, Executor, Phase, Record, Task, Wait};

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Complete(u64),
    Waiting(Wait),
}

impl Wait {
    /// Scoped to this pinned executor, never an authority by itself.
    pub fn serial(self) -> u64 {
        self.serial
    }
}

const STATE: u64 = (1 << 32) | 1;

impl<const N: usize> Executor<'_, N> {
    /// Register the trusted runtime's terminal channel continuation separately
    /// from the module's Receive$resume. Both must be pinned for this instance.
    pub fn bind_channel(&mut self, resume: u64) -> Result<(), Error> {
        if resume == 0
            || resume == self.function.resume
            || self.channel.is_some()
            || self.serial != 0
            || self.draining
        {
            return Err(Error::State);
        }
        self.channel = Some(resume);
        Ok(())
    }

    /// Enter Receive with two reserved cframe slots. The channel helper uses
    /// the terminal slot only on suspension. An immediate result leaves both
    /// slots empty. The entry returns None only when TLS publishes the parent.
    pub fn receive(
        &mut self,
        task: Task,
        parameter: u64,
        call: impl FnOnce(&mut [u64; 4], &mut [u64; 4]) -> Option<u64>,
    ) -> Result<Delivery, Error> {
        self.receive_before_park(task, parameter, call, |_| None)
    }

    /// The signed entry must publish and return both verified frames before
    /// submission. The owner may stop here. It must retain this executor and
    /// both slots until returning a latched result or a still pending wait.
    pub fn receive_before_park(
        &mut self,
        task: Task,
        parameter: u64,
        call: impl FnOnce(&mut [u64; 4], &mut [u64; 4]) -> Option<u64>,
        submit: impl FnOnce(Wait) -> Option<u64>,
    ) -> Result<Delivery, Error> {
        let channel = self.channel.ok_or(Error::State)?;
        if self.active(task, Phase::Running)?.root != 0 || parameter == 0 {
            return Err(Error::State);
        }
        let mut free = self
            .pool
            .iter()
            .enumerate()
            .filter(|(_, slot)| **slot == [0; 4]);
        let (first, _) = free.next().ok_or(Error::Capacity)?;
        let (second, _) = free.next().ok_or(Error::Capacity)?;
        let wait = self.prepare(task)?;
        let [parent, child] = self
            .pool
            .get_disjoint_mut([first, second])
            .map_err(|_| Error::Capacity)?;
        let expected = [
            child.as_ptr().addr() as u64,
            self.function.resume,
            STATE,
            parameter,
        ];
        let result = call(parent, child);
        if let Some(value) = result {
            if *parent != [0; 4] || *child != [0; 4] {
                self.faulted = true;
                return Err(Error::State);
            }
            self.abort(task)?;
            return Ok(Delivery::Complete(value));
        }
        if *parent != expected || *child != [0, channel, STATE, 0] {
            self.faulted = true;
            return Err(Error::Layout);
        }
        self.staged = parent.as_ptr().addr() as u64;
        if let Some(value) = submit(wait)
            && self.signal(wait, value)?
        {
            self.faulted = true;
            return Err(Error::State);
        }
        self.tasks[task.index].as_mut().ok_or(Error::Stale)?.receive =
            Some((expected[0], parameter));
        self.park(task)?;
        Ok(Delivery::Waiting(wait))
    }

    /// Retire a stopped scalar Receive with no defers, only after the
    /// owner settles pre-claim cancellation or the framework irrevocably
    /// takes over late completion after claim. In the latter case the
    /// framework must still drain the endpoint independently of this task.
    /// A selected timeout or cancellation must first be consumed by the
    /// owner through take_selected_receive.
    /// Never discard a running task, latched result or unrelated wait.
    pub fn retire_cancelled_receive(&mut self, wait: Wait) -> Result<(), Error> {
        let record = self.record(wait.task)?;
        if record.wait != wait.serial
            || record.phase != Phase::Suspended
            || record.result.is_some()
            || self.current.is_some()
        {
            return Err(Error::Stale);
        }
        let (parent, child) = self.receive_pair(record)?;
        if record.selection.is_some_and(|s| !s.retiring()) {
            return Err(Error::Stale);
        }
        self.pool[parent] = [0; 4];
        self.pool[child] = [0; 4];
        self.tasks[wait.task.index] = None;
        Ok(())
    }

    pub(super) fn receive_pair(&self, record: &Record) -> Result<(usize, usize), Error> {
        let (child, parameter) = record.receive.ok_or(Error::State)?;
        let first = self.index(record.root)?;
        let second = self.index(child)?;
        let channel = self.channel.ok_or(Error::State)?;
        if self.pool[first] != [child, self.function.resume, STATE, parameter]
            || self.pool[second] != [0, channel, STATE, 0]
        {
            return Err(Error::Layout);
        }
        Ok((first, second))
    }

    /// Recheck the entire pair before indirect dispatch. A repeated suspend
    /// retains both slots. Completion requires the generated parent to unlink
    /// its child before the runtime can clear either slot.
    pub fn resume_receive(
        &mut self,
        task: Task,
        call: impl FnOnce(&mut [u64; 4], &mut [u64; 4], u64) -> Option<u64>,
    ) -> Result<Delivery, Error> {
        let channel = self.channel.ok_or(Error::State)?;
        let record = self.record(task)?;
        if record.phase != Phase::Ready || record.selection.is_some() {
            return Err(Error::State);
        }
        let (first, second) = self.receive_pair(record)?;
        let mut expected = self.pool[first];
        let terminal = [0, channel, STATE, 0];
        let result = self.enter_checked(task)?.ok_or(Error::State)?;
        let [parent, child] = self
            .pool
            .get_disjoint_mut([first, second])
            .map_err(|_| Error::State)?;
        let value = call(parent, child, result);
        if value.is_some() {
            expected[0] = 0;
        }
        if *parent != expected || *child != terminal {
            self.faulted = true;
            return Err(Error::State);
        }
        if let Some(value) = value {
            *child = [0; 4];
            self.tasks[task.index].as_mut().ok_or(Error::Stale)?.receive = None;
            self.complete(task)?;
            Ok(Delivery::Complete(value))
        } else {
            let wait = self.prepare(task)?;
            self.park(task)?;
            Ok(Delivery::Waiting(wait))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::select::{
        Event::{Cancelled, Closed, Elapsed, Received},
        Selected,
        channel::{
            Case::{Cancel, Receive, Timer},
            Channels, Trigger,
        },
    };

    fn suspend(e: &mut Executor<'_, 2>, parameter: u64) -> (Task, Wait) {
        let task = e.spawn().unwrap();
        e.enter(task).unwrap();
        let Delivery::Waiting(wait) = e
            .receive(task, parameter, |parent, child| {
                *child = [0, 2, STATE, 0];
                *parent = [child.as_ptr().addr() as u64, 1, STATE, parameter];
                None
            })
            .unwrap()
        else {
            panic!()
        };
        (task, wait)
    }

    #[test]
    fn immediate_or_invalid_return_cannot_submit_external_work() {
        let mut slots = [[0; 4]; 2];
        let mut e = Executor::<1>::new(&mut slots, 1, 1).unwrap();
        e.bind_channel(2).unwrap();
        let task = e.spawn().unwrap();
        e.enter(task).unwrap();
        assert_eq!(
            e.receive_before_park(task, 32, |_, _| Some(5), |_| panic!()),
            Ok(Delivery::Complete(5))
        );
        assert_eq!(
            e.receive_before_park(task, 32, |_, _| None, |_| panic!()),
            Err(Error::Layout)
        );
        assert_eq!(e.roots(&mut []), Err(Error::State));
    }

    #[test]
    fn early_delivery_latches_once_and_prevents_cancellation() {
        let mut slots = [[0; 4]; 2];
        let mut e = Executor::<1>::new(&mut slots, 1, 1).unwrap();
        e.bind_channel(2).unwrap();
        let task = e.spawn().unwrap();
        e.enter(task).unwrap();
        let Delivery::Waiting(wait) = e
            .receive_before_park(
                task,
                32,
                |p, c| {
                    *p = [c.as_ptr().addr() as u64, 1, STATE, 32];
                    *c = [0, 2, STATE, 0];
                    None
                },
                |wait| {
                    assert_eq!(wait.serial(), 2);
                    Some(42)
                },
            )
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(e.phase(task), Ok(Phase::Ready));
        assert_eq!(e.signal(wait, 7), Err(Error::Stale));
        assert_eq!(e.retire_cancelled_receive(wait), Err(Error::Stale));
        assert_eq!(e.roots(&mut [0]).unwrap(), [32]);
        assert_eq!(
            e.resume_receive(task, |p, _, v| {
                p[0] = 0;
                Some(v + 11)
            }),
            Ok(Delivery::Complete(53))
        );
        e.exit(task).unwrap();
        e.retire().unwrap();
    }

    #[test]
    fn cancelled_pair_is_scrubbed_before_reuse() {
        let mut slots = [[0; 4]; 2];
        let mut e = Executor::<2>::new(&mut slots, 1, 1).unwrap();
        e.bind_channel(2).unwrap();
        let (old, w) = suspend(&mut e, 32);
        e.pool[0][3] = 24;
        assert_eq!(e.retire_cancelled_receive(w), Err(Error::Layout));
        assert_eq!(e.phase(old), Ok(Phase::Suspended));
        e.pool[0][3] = 32;
        e.retire_cancelled_receive(w).unwrap();
        assert_eq!(e.pool, [[0; 4]; 2]);
        let (new, next) = suspend(&mut e, 48);
        assert_eq!(e.signal(w, 7), Err(Error::Stale));
        assert_eq!(e.retire_cancelled_receive(w), Err(Error::Stale));
        assert_eq!(e.resume_receive(old, |_, _, _| panic!()), Err(Error::Stale));
        assert_eq!(e.roots(&mut [0]).unwrap(), [48]);
        assert_eq!(e.phase(new), Ok(Phase::Suspended));
        e.retire_cancelled_receive(next).unwrap();
        e.retire().unwrap();
    }

    #[test]
    fn pair_ownership_root_integrity_and_generation() {
        let mut pool = [[0; 4]; 4];
        let mut e = Executor::<2>::new(&mut pool, 11, 1).unwrap();
        e.bind_channel(2).unwrap();
        let (a, wa) = suspend(&mut e, 32);
        let (b, wb) = suspend(&mut e, 40);
        assert!(!e.drain());
        assert!(e.signal(wa, 3).unwrap());
        assert!(e.signal(wb, 4).unwrap());
        assert_eq!(e.enter(a), Err(Error::State));
        let original = e.pool[0];
        for slot in 0..4 {
            e.pool[0][slot] = if slot == 0 || slot == 3 {
                e.pool[2][slot]
            } else {
                original[slot] ^ 1
            };
            assert_eq!(e.roots(&mut [0; 2]), Err(Error::Layout));
            assert_eq!(e.resume_receive(a, |_, _, _| panic!()), Err(Error::Layout));
            e.pool[0] = original;
        }
        assert_eq!(e.roots(&mut [0; 2]).unwrap(), &[32, 40]);
        for (task, value) in [(b, 4), (a, 3)] {
            let result = e.resume_receive(task, |parent, _, message| {
                parent[0] = 0;
                Some(message)
            });
            assert_eq!(result, Ok(Delivery::Complete(value)));
            e.exit(task).unwrap();
        }
        assert!(e.drain());
        let mut new = Executor::<2>::new(&mut pool, 12, 1).unwrap();
        new.bind_channel(2).unwrap();
        let _ = suspend(&mut new, 32);
        assert_eq!(new.signal(wa, 9), Err(Error::Stale));
        assert_eq!(new.resume_receive(a, |_, _, _| panic!()), Err(Error::Stale));
    }

    #[test]
    fn exhausted_pair_does_not_enter_or_consume_another_wait() {
        let mut pool = [[0; 4]; 3];
        let mut e = Executor::<2>::new(&mut pool, 11, 1).unwrap();
        e.bind_channel(2).unwrap();
        let (a, wait) = suspend(&mut e, 32);
        let b = e.spawn().unwrap();
        e.enter(b).unwrap();
        assert_eq!(e.receive(b, 40, |_, _| panic!()), Err(Error::Capacity));
        assert_eq!(e.roots(&mut [0]).unwrap(), &[32]);
        assert_eq!(e.signal(wait, 31), Ok(true));
        assert_eq!(e.signal(wait, 99), Err(Error::Stale));
        assert_eq!(e.resume_receive(a, |_, _, _| panic!()), Err(Error::State));
        e.exit(b).unwrap();
        assert_eq!(
            e.resume_receive(a, |parent, _, value| {
                parent[0] = 0;
                Some(value + 11)
            }),
            Ok(Delivery::Complete(42))
        );
        assert_eq!(e.signal(wait, 99), Err(Error::Stale));
        e.exit(a).unwrap();
        assert!(e.drain());
    }

    #[test]
    fn retirement_pins_both_entries_until_last_exit() {
        let mut pool = [[0; 4]; 2];
        let mut e = Executor::<2>::new(&mut pool, 1, 1).unwrap();
        e.bind_channel(2).unwrap();
        let (task, wait) = suspend(&mut e, 32);
        assert_eq!(e.retire(), Err(Error::State));
        assert_eq!(e.spawn(), Err(Error::State));
        assert_eq!((e.function.resume, e.channel), (1, Some(2)));
        assert_eq!(e.signal(wait, 7), Ok(true));
        assert_eq!(e.retire(), Err(Error::State));
        assert_eq!(
            e.resume_receive(task, |parent, _, v| {
                parent[0] = 0;
                Some(v)
            }),
            Ok(Delivery::Complete(7))
        );
        assert_eq!(e.retire(), Err(Error::State));
        e.exit(task).unwrap();
        assert_eq!(e.retire(), Ok(()));
        assert_eq!((e.function.resume, e.channel), (0, None));
        assert_eq!(e.retire(), Err(Error::Stale));
        assert_eq!(e.bind_channel(2), Err(Error::State));
        assert_eq!(e.signal(wait, 8), Err(Error::Stale));
    }

    #[test]
    fn incorrect_foreign_completion_keeps_instance_pinned() {
        let mut pool = [[0; 4]; 2];
        let mut e = Executor::<2>::new(&mut pool, 1, 1).unwrap();
        e.bind_channel(2).unwrap();
        let (task, wait) = suspend(&mut e, 32);
        e.signal(wait, 7).unwrap();
        assert_eq!(e.resume_receive(task, |_, _, _| Some(7)), Err(Error::State));
        assert_eq!(e.roots(&mut [0]), Err(Error::State));
        assert_eq!(e.spawn(), Err(Error::State));
        assert!(!e.drain());
    }
    #[test]
    fn adopt_buffered_receive_preserves_winner_until_verified_take() {
        let mut slots = [[0; 4]; 2];
        let mut e = Executor::<2>::new(&mut slots, 1, 1).unwrap();
        e.bind_channel(2).unwrap();
        let mut q = Channels::<2, 1, 1>::new(&e);
        let (task, wait) = suspend(&mut e, 32);
        q.try_send(&mut e, 0, 42).unwrap();
        let cases = [Receive(0), Receive(0), Cancel];
        e.pool[0][3] = 100;
        assert_eq!(q.adopt_receive(&mut e, wait, cases), Err(Error::Layout));
        e.pool[0][3] = 32;
        assert_eq!(
            q.adopt_receive(&mut e, wait, [Receive(1)]),
            Err(Error::State)
        );
        let ([_, _, cancel], wake) = q.adopt_receive(&mut e, wait, cases).unwrap();
        assert_eq!(wake, Some(task));
        assert_eq!(
            q.trigger(&mut e, cancel, Trigger::Cancel),
            Err(Error::Stale)
        );
        assert_eq!(e.enter_select(task), Err(Error::State));
        assert_eq!(e.enter(task), Err(Error::State));
        assert_eq!(e.signal(wait, 99), Err(Error::Stale));
        assert_eq!(
            e.resume_receive(task, |_, _, _| panic!()),
            Err(Error::State)
        );
        assert_eq!(e.retire_cancelled_receive(wait), Err(Error::Stale));
        assert_eq!(e.roots(&mut [0]).unwrap(), [32]);
        e.pool[1][1] = 3;
        assert_eq!(e.take_selected_receive(wait), Err(Error::Layout));
        e.pool[1][1] = 2;
        assert_eq!(
            e.take_selected_receive(wait),
            Ok(Selected {
                index: 0,
                event: Received(42)
            })
        );
        assert_eq!(e.take_selected_receive(wait), Err(Error::Stale));
        assert_eq!(
            e.resume_receive(task, |p, _, value| {
                p[0] = 0;
                Some(value)
            }),
            Ok(Delivery::Complete(42))
        );
        e.exit(task).unwrap();
        e.retire().unwrap();
    }

    #[test]
    fn selected_timeout_and_cancellation_authorize_only_pair_retirement() {
        let mut slots = [[0; 4]; 2];
        let mut previous = None;
        for generation in 1..=2 {
            let mut e = Executor::<2>::new(&mut slots, generation, 1).unwrap();
            e.bind_channel(2).unwrap();
            let mut q = Channels::<2, 1, 0>::new(&e);
            let (task, wait) = suspend(&mut e, 32);
            let cases = [Timer { deadline: 5 }, Cancel, Receive(0)];
            if let Some(old) = previous {
                assert_eq!(q.adopt_receive(&mut e, old, cases), Err(Error::Stale));
            }
            let ([timer, cancel, _], wake) = q.adopt_receive(&mut e, wait, cases).unwrap();
            assert_eq!(wake, None);
            assert_eq!(q.adopt_receive(&mut e, wait, cases), Err(Error::Stale));
            assert_eq!(e.signal(wait, 42), Err(Error::Stale));
            assert_eq!(e.retire_cancelled_receive(wait), Err(Error::Stale));
            assert_eq!(e.take_selected_receive(wait), Err(Error::Stale));
            let (ticket, trigger, expected) = if generation == 1 {
                (timer, Trigger::Clock(5), Elapsed)
            } else {
                (cancel, Trigger::Cancel, Cancelled)
            };
            assert_eq!(q.trigger(&mut e, ticket, trigger), Ok(Some(task)));
            assert_eq!(e.retire_cancelled_receive(wait), Err(Error::Stale));
            assert_eq!(e.take_selected_receive(wait).unwrap().event, expected);
            assert_eq!(e.take_selected_receive(wait), Err(Error::Stale));
            assert_eq!(q.adopt_receive(&mut e, wait, cases), Err(Error::Stale));
            assert_eq!(e.signal(wait, 99), Err(Error::Stale));
            assert_eq!(
                e.resume_receive(task, |_, _, _| panic!()),
                Err(Error::State)
            );
            assert_eq!(e.retire(), Err(Error::State));
            e.retire_cancelled_receive(wait).unwrap();
            assert_eq!(e.pool, [[0; 4]; 2]);
            e.retire().unwrap();
            previous = Some(wait);
        }
    }

    #[test]
    fn adopted_fifo_uses_registration_order_and_closure_delivers_zero() {
        let mut slots = [[0; 4]; 4];
        let mut e = Executor::<2>::new(&mut slots, 1, 1).unwrap();
        e.bind_channel(2).unwrap();
        let mut q = Channels::<2, 1, 0>::new(&e);
        let (a, wa) = suspend(&mut e, 32);
        let (b, wb) = suspend(&mut e, 48);
        for wait in [wb, wa] {
            assert_eq!(q.adopt_receive(&mut e, wait, [Receive(0)]).unwrap().1, None);
        }
        assert_eq!(e.retire(), Err(Error::State));
        assert_eq!(q.try_send(&mut e, 0, 31), Ok(Some(b)));
        assert_eq!(q.close(&mut e, 0), Ok([Some(a), None]));
        for (task, wait, expected, scalar) in [(a, wa, Closed, 0), (b, wb, Received(31), 31)] {
            assert_eq!(e.take_selected_receive(wait).unwrap().event, expected);
            assert_eq!(
                e.resume_receive(task, |p, _, value| {
                    p[0] = 0;
                    Some(value)
                }),
                Ok(Delivery::Complete(scalar))
            );
            e.exit(task).unwrap();
        }
        e.retire().unwrap();
    }

    #[test]
    fn stale_adoption_cannot_replace_a_reparked_wait_or_latched_result() {
        let mut slots = [[0; 4]; 2];
        let mut e = Executor::<2>::new(&mut slots, 1, 1).unwrap();
        e.bind_channel(2).unwrap();
        let mut q = Channels::<2, 1, 0>::new(&e);
        let (task, first) = suspend(&mut e, 32);
        assert_eq!(e.signal(first, 7), Ok(true));
        assert_eq!(q.adopt_receive(&mut e, first, [Cancel]), Err(Error::Stale));
        let Delivery::Waiting(next) = e
            .resume_receive(task, |_, _, v| {
                assert_eq!(v, 7);
                None
            })
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(q.adopt_receive(&mut e, first, [Cancel]), Err(Error::Stale));
        q.close(&mut e, 0).unwrap();
        assert_eq!(
            q.adopt_receive(&mut e, next, [Receive(0)]).unwrap().1,
            Some(task)
        );
        assert_eq!(e.take_selected_receive(first), Err(Error::Stale));
        assert_eq!(e.take_selected_receive(next).unwrap().event, Closed);
        e.resume_receive(task, |p, _, value| {
            p[0] = 0;
            Some(value)
        })
        .unwrap();
        e.exit(task).unwrap();
        e.retire().unwrap();
    }
}
