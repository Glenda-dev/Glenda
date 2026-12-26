//! One layout reader and one registered Receive callback per executor.
//! The owner serializes all use. Tokens carry no code or frame addresses.
use super::{Delivery, Error, Executor, Phase, Wait};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

// Distinguish even executors created with identical generation numbers and
// recycled storage. This counter publishes no data. Zero denotes a free slot.
static LAST: AtomicU64 = AtomicU64::new(0);

fn issue(last: &AtomicU64) -> Result<u64, Error> {
    last.try_update(Relaxed, Relaxed, |n| n.checked_add(1))
        .map(|n| n + 1)
        .map_err(|_| Error::Capacity)
}

#[derive(Default)]
pub(super) struct Pins {
    reader: u64,
    callback: u64,
}

impl Pins {
    pub(super) fn empty(&self) -> bool {
        self.reader == 0 && self.callback == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutReader {
    generation: u64,
    id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Callback {
    wait: Wait,
    id: u64,
}

/// Address-free snapshot of the checked four-word Receive layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiveLayout {
    pub bytes: usize,
    pub pointer_bytes: usize,
    pub bitmap: u8,
}

impl<const N: usize> Executor<'_, N> {
    fn admitting_pin(&self) -> Result<(), Error> {
        if self.draining || self.faulted {
            return Err(Error::State);
        }
        Ok(())
    }

    pub fn hold_layout(&mut self) -> Result<LayoutReader, Error> {
        self.admitting_pin()?;
        if self.pins.reader != 0 {
            return Err(Error::Capacity);
        }
        self.pins.reader = issue(&LAST)?;
        Ok(LayoutReader {
            generation: self.function.generation,
            id: self.pins.reader,
        })
    }

    fn check_reader(&self, reader: LayoutReader) -> Result<(), Error> {
        if reader.generation != self.function.generation || self.pins.reader != reader.id {
            return Err(Error::Stale);
        }
        Ok(())
    }

    pub fn read_layout(&self, reader: LayoutReader) -> Result<ReceiveLayout, Error> {
        self.check_reader(reader)?;
        if self.faulted {
            return Err(Error::State);
        }
        let layout = self.function.layout;
        let &[bitmap] = layout.bitmap else {
            return Err(Error::Layout);
        };
        Ok(ReceiveLayout {
            bytes: layout.bytes,
            pointer_bytes: layout.pointer_bytes,
            bitmap,
        })
    }

    pub fn release_layout(&mut self, reader: LayoutReader) -> Result<(), Error> {
        self.check_reader(reader)?;
        self.pins.reader = 0;
        Ok(())
    }

    /// Hold the module's existing Resume for this suspended pair. Dispatch
    /// consumes the wait, but the registration pins code until unregistered.
    pub fn register_callback(&mut self, wait: Wait) -> Result<Callback, Error> {
        self.admitting_pin()?;
        if self.pins.callback != 0 {
            return Err(Error::Capacity);
        }
        let record = self.record(wait.task)?;
        if record.wait != wait.serial
            || record.phase != Phase::Suspended
            || record.selection.is_some()
        {
            return Err(Error::Stale);
        }
        self.receive_pair(record)?;
        self.pins.callback = issue(&LAST)?;
        Ok(Callback {
            wait,
            id: self.pins.callback,
        })
    }

    fn check_callback(&self, callback: Callback) -> Result<(), Error> {
        if callback.wait.task.generation != self.function.generation
            || self.pins.callback != callback.id
        {
            return Err(Error::Stale);
        }
        Ok(())
    }

    /// Dispatch through the same trusted adapter and revalidate both frames.
    /// A repark, cancellation or exit permanently invalidates this dispatch.
    pub fn resume_callback(
        &mut self,
        callback: Callback,
        call: impl FnOnce(&mut [u64; 4], &mut [u64; 4], u64) -> Option<u64>,
    ) -> Result<Delivery, Error> {
        self.check_callback(callback)?;
        let wait = callback.wait;
        if self.record(wait.task)?.wait != wait.serial {
            return Err(Error::Stale);
        }
        self.resume_receive(wait.task, call)
    }

    pub fn unregister_callback(&mut self, callback: Callback) -> Result<(), Error> {
        self.check_callback(callback)?;
        self.pins.callback = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suspended(pool: &mut [[u64; 4]; 2], generation: u64) -> (Executor<'_, 1>, Wait) {
        let mut e = Executor::new(pool, generation, 1).unwrap();
        e.bind_channel(2).unwrap();
        let task = e.spawn().unwrap();
        e.enter(task).unwrap();
        let Delivery::Waiting(wait) = e
            .receive(task, 8, |parent, child| {
                *child = [0, 2, (1 << 32) | 1, 0];
                *parent = [child.as_ptr().addr() as u64, 1, (1 << 32) | 1, 8];
                None
            })
            .unwrap()
        else {
            panic!()
        };
        (e, wait)
    }

    #[test]
    fn reader_and_callback_independently_block_after_exit() {
        for reader_last in [false, true] {
            let mut pool = [[0; 4]; 2];
            let (mut e, wait) = suspended(&mut pool, 7);
            let reader = e.hold_layout().unwrap();
            let callback = e.register_callback(wait).unwrap();
            assert_eq!(e.hold_layout(), Err(Error::Capacity));
            assert_eq!(e.register_callback(wait), Err(Error::Capacity));
            assert_eq!(e.retire(), Err(Error::State));
            assert_eq!(e.hold_layout(), Err(Error::State));
            assert_eq!(e.register_callback(wait), Err(Error::State));
            assert!(!e.tasks_drained());
            assert_eq!(
                e.resume_callback(callback, |_, _, _| panic!()),
                Err(Error::State)
            );
            assert_eq!(e.signal(wait, 42), Ok(true));
            assert_eq!(
                e.resume_callback(callback, |parent, _, value| {
                    parent[0] = 0;
                    Some(value)
                }),
                Ok(Delivery::Complete(42))
            );
            e.exit(wait.task).unwrap();
            assert!(e.tasks_drained());
            assert_eq!(
                e.resume_callback(callback, |_, _, _| panic!()),
                Err(Error::Stale)
            );
            assert_eq!(e.retire(), Err(Error::State));
            if reader_last {
                e.unregister_callback(callback).unwrap();
            } else {
                e.release_layout(reader).unwrap();
            }
            assert_eq!(e.retire(), Err(Error::State));
            assert_eq!(e.function.resume, 1);
            assert_eq!(e.channel, Some(2));
            if reader_last {
                assert_eq!(
                    e.read_layout(reader),
                    Ok(ReceiveLayout {
                        bytes: 32,
                        pointer_bytes: 32,
                        bitmap: 9
                    })
                );
                e.release_layout(reader).unwrap();
            } else {
                e.unregister_callback(callback).unwrap();
            }
            assert_eq!(e.hold_layout(), Err(Error::State));
            assert_eq!(e.register_callback(wait), Err(Error::State));
            e.retire().unwrap();
            assert_eq!(e.function.resume, 0);
            assert_eq!(e.channel, None);
            assert!(e.pins.empty());
            assert_eq!(e.read_layout(reader), Err(Error::Stale));
            assert_eq!(e.release_layout(reader), Err(Error::Stale));
            assert_eq!(e.unregister_callback(callback), Err(Error::Stale));
        }
    }

    #[test]
    fn repark_and_slot_reuse_do_not_revive_callbacks() {
        let mut pool = [[0; 4]; 2];
        let (mut e, wait) = suspended(&mut pool, 1);
        let old = e.register_callback(wait).unwrap();
        e.signal(wait, 0).unwrap();
        let Delivery::Waiting(next) = e.resume_callback(old, |_, _, _| None).unwrap() else {
            panic!()
        };
        assert_eq!(
            e.resume_callback(old, |_, _, _| panic!()),
            Err(Error::Stale)
        );
        e.unregister_callback(old).unwrap();
        assert_eq!(e.register_callback(wait), Err(Error::Stale));
        let callback = e.register_callback(next).unwrap();
        assert_eq!(e.unregister_callback(old), Err(Error::Stale));
        assert_eq!(
            e.resume_callback(old, |_, _, _| panic!()),
            Err(Error::Stale)
        );
        e.retire_cancelled_receive(next).unwrap();
        let reused = e.spawn().unwrap();
        assert_eq!(
            e.resume_callback(callback, |_, _, _| panic!()),
            Err(Error::Stale)
        );
        e.enter(reused).unwrap();
        e.exit(reused).unwrap();
        assert!(!e.drain());
        e.unregister_callback(callback).unwrap();
        e.retire().unwrap();
    }

    #[test]
    fn neither_generation_nor_equal_task_ids_authorize_other_registrations() {
        let mut first = [[0; 4]; 2];
        let (mut a, wait) = suspended(&mut first, 1);
        let reader = a.hold_layout().unwrap();
        let callback = a.register_callback(wait).unwrap();
        for generation in [1, 2] {
            let mut pool = [[0; 4]; 2];
            let (mut b, other) = suspended(&mut pool, generation);
            let own_reader = b.hold_layout().unwrap();
            let own_callback = b.register_callback(other).unwrap();
            assert_eq!(b.read_layout(reader), Err(Error::Stale));
            assert_eq!(b.release_layout(reader), Err(Error::Stale));
            assert_eq!(
                b.resume_callback(callback, |_, _, _| panic!()),
                Err(Error::Stale)
            );
            assert_eq!(b.unregister_callback(callback), Err(Error::Stale));
            b.release_layout(own_reader).unwrap();
            b.unregister_callback(own_callback).unwrap();
            b.retire_cancelled_receive(other).unwrap();
            b.retire().unwrap();
        }
        a.release_layout(reader).unwrap();
        let next = a.hold_layout().unwrap();
        assert_eq!(a.release_layout(reader), Err(Error::Stale));
        a.release_layout(next).unwrap();
        a.unregister_callback(callback).unwrap();
        a.retire_cancelled_receive(wait).unwrap();
        a.retire().unwrap();
    }

    #[test]
    fn valid_pair_required_at_registration_and_dispatch() {
        let mut pool = [[0; 4]; 2];
        let (mut e, wait) = suspended(&mut pool, 1);
        e.pool[0][1] = 3;
        assert_eq!(e.register_callback(wait), Err(Error::Layout));
        e.pool[0][1] = 1;
        let callback = e.register_callback(wait).unwrap();
        e.signal(wait, 42).unwrap();
        e.pool[1][1] = 3;
        assert_eq!(
            e.resume_callback(callback, |_, _, _| panic!()),
            Err(Error::Layout)
        );
        assert!(!e.drain());
    }

    #[test]
    fn serial_exhaustion_is_permanent() {
        let last = AtomicU64::new(u64::MAX - 1);
        assert_eq!(issue(&last), Ok(u64::MAX));
        for _ in 0..2 {
            assert_eq!(issue(&last), Err(Error::Capacity));
        }
    }
}
