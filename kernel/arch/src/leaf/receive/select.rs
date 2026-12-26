//! Reuse the signed sender's two-frame Receive. The executor owner arbitrates
//! scalar events in Rust, and only the original LLGo continuation consumes data.
use super::*;
use glenda_go_runtime::lifecycle::select::{
    Event::{Cancelled, Closed, Elapsed, Received},
    Selected,
    channel::{
        Case::{Cancel, Receive, Timer},
        Channels, SendError, Trigger,
    },
};

pub(super) fn run(c: &mut Carrier, e: &mut Executor<'_, 2>, entry: u64) {
    let mut queues = Channels::<2, 2, 1>::new(e);
    let mut old = None;
    let mut wakes = 0;
    let mut resumed = 0;
    let mut retired = 0;
    for (serial, winner, index, event) in [
        (12, "send", 1, Received(31)),
        (14, "timer", 2, Elapsed),
        (16, "cancel", 3, Cancelled),
        (18, "buffer", 1, Received(37)),
        (20, "closed", 1, Closed),
    ] {
        if event == Received(37) {
            // Closing a buffered channel still delivers its last value first.
            require(queues.try_send(e, 1, 37) == Ok(None));
            require(queues.close(e, 1) == Ok([None; 2]));
            require(queues.try_send(e, 1, 99) == Err(SendError::Closed(99)));
        }
        let (task, Delivery::Waiting(wait)) = c.start(e, entry, false) else {
            fail("select did not suspend")
        };
        require(
            wait.serial() == serial
                && c.published
                && c.suspended == c.parent
                && e.phase(task) == Ok(Phase::Suspended),
        );
        c.suspended = 0;
        let deadline = if event == Elapsed {
            machine::ticks()
        } else {
            u64::MAX
        };
        let cases = [Receive(0), Receive(1), Timer { deadline }, Cancel];
        let ([_, _, timer, cancel], ready) = queues.adopt_receive(e, wait, cases).unwrap();
        if let Some(previous) = old.replace(cancel) {
            require(queues.trigger(e, previous, Trigger::Cancel) == Err(Error::Stale));
        }
        require(e.signal(wait, 99) == Err(Error::Stale));
        require(e.retire_cancelled_receive(wait) == Err(Error::Stale));
        c.check_roots(e.roots(&mut [0]).unwrap(), 0);

        let wake = match event {
            Received(37) | Closed => ready,
            _ => {
                require(ready.is_none());
                match event {
                    Received(value) => queues.try_send(e, 1, value).unwrap(),
                    Elapsed => queues
                        .trigger(e, timer, Trigger::Clock(machine::ticks()))
                        .unwrap(),
                    Cancelled => queues.trigger(e, cancel, Trigger::Cancel).unwrap(),
                    Closed => unreachable!(),
                }
            }
        };
        require(
            wake == Some(task)
                && e.phase(task) == Ok(Phase::Ready)
                && queues.trigger(e, timer, Trigger::Clock(machine::ticks())) == Err(Error::Stale)
                && queues.trigger(e, cancel, Trigger::Cancel) == Err(Error::Stale)
                && e.take_selected_receive(wait) == Ok(Selected { index, event })
                && e.take_selected_receive(wait) == Err(Error::Stale),
        );
        wakes += 1;
        match event {
            Received(_) | Closed => {
                c.closed = event == Closed;
                let value = if let Received(v) = event { v } else { 0 };
                let result = value + 11;
                require(c.resume(e, entry, task, true) == Delivery::Complete(result));
                require(c.released && c.output == result);
                e.exit(task).unwrap();
                resumed += 1;
                log(format_args!(
                    "GLENDA:NATIVE_SELECT wait={serial} winner={winner} index={index} value={value} result={result}"
                ));
            }
            Cancelled | Elapsed => {
                require(e.signal(wait, 99) == Err(Error::Stale));
                e.retire_cancelled_receive(wait).unwrap();
                require(!c.released && c.output == 0);
                retired += 1;
                log(format_args!(
                    "GLENDA:NATIVE_SELECT wait={serial} winner={winner} index={index} resume=0"
                ));
            }
        }
        require(
            e.phase(task) == Err(Error::Stale)
                && e.roots(&mut []).unwrap().is_empty()
                && c.shadow == 0
                && c.suspended == 0,
        );
    }
    // Channel 0 lost every election. No waiter may survive task-slot reuse.
    require(queues.close(e, 0) == Ok([None; 2]));
    log(format_args!(
        "GLENDA:NATIVE_SELECTED registrations=20 wakes={wakes} resumed={resumed} retired={retired} roots=0 stale=denied"
    ));
}
