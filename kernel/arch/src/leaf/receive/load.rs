//! Single-owner latency measurements over actual signed Receive calls.
//! A repark retains the same pair. A wave keeps sixteen pairs live at once.
use super::*;

const WIDTH: usize = 16;
const REPARKS: usize = 8;
type Pool = [Frame; 2 * WIDTH];
type Ticket = Option<(Task, Wait)>;

#[repr(C)]
pub(super) struct Workspace {
    pub(super) span: [[u64; 2]; 4],
    pub(super) frames: Pool,
}

const _: () = assert!(size_of::<Workspace>() <= PAGE as usize);

#[derive(Default)]
struct Counts {
    roots: usize,
    allocated: usize,
    reparks: usize,
    released: usize,
}

#[inline(never)]
pub(super) fn measure(
    c: &mut Carrier<'_, '_>,
    frames: &mut Pool,
    generation: u64,
    resume: u64,
    entry: u64,
) {
    // Use an isolated task namespace for the timing pool. No wait or
    // registration crosses into the two-task retirement diagnostic.
    let mut e = Executor::<WIDTH>::new(frames, generation | (1 << 63), resume).unwrap();
    e.bind_channel(deliver as *const () as u64).unwrap();
    let task_bytes = (size_of_val(&e) - size_of::<Executor<'_, 0>>()) / WIDTH;
    let frame_bytes = size_of::<Pool>() / WIDTH;
    let ticket_bytes = size_of::<Ticket>();
    for (kind, width, repeat) in [("repark", 1, REPARKS), ("wave", WIDTH, 0)] {
        let mut totals = Counts::default();
        let mut tickets: [Ticket; WIDTH] = [None; WIDTH];
        sample(kind, |record| {
            let mut counts = Counts::default();
            let before = machine::ticks();
            for slot in &mut tickets[..width] {
                let (task, Delivery::Waiting(wait)) = c.start(&mut e, entry, false) else {
                    fail("Go timed wait")
                };
                // Gate 5 accepts one actual 32-byte parent allocation per
                // call. Gate 4 lends the separate terminal slot.
                require(c.allocated && c.published && c.suspended == c.parent);
                counts.allocated += usize::from(c.allocated);
                c.suspended = 0;
                *slot = Some((task, wait));
            }
            let mut storage = [0; WIDTH];
            let roots = e.roots(&mut storage).unwrap();
            require(roots.len() == width && roots.iter().all(|&p| p == c.parameter));
            counts.roots = roots.len();
            for (i, slot) in tickets[..width].iter_mut().enumerate().rev() {
                let (task, mut wait) = slot.take().unwrap();
                // The carrier's release latch is per invocation. The
                // executor revalidates the pair when switching tasks.
                c.released = false;
                for _ in 0..repeat {
                    require(e.signal(wait, 0) == Ok(true));
                    let Delivery::Waiting(next) = c.resume(&mut e, entry, task, false) else {
                        fail("Go timed repark")
                    };
                    require(next != wait && !c.released);
                    wait = next;
                    counts.reparks += 1;
                }
                let value = 31 + i as u64;
                require(e.signal(wait, value) == Ok(true));
                require(c.resume(&mut e, entry, task, true) == Delivery::Complete(value + 11));
                counts.released += usize::from(c.released);
                e.exit(task).unwrap();
            }
            let elapsed = machine::ticks().wrapping_sub(before);
            require(e.tasks_drained() && counts.released == width);
            if record {
                totals.allocated += counts.allocated;
                totals.released += counts.released;
                totals.reparks += counts.reparks;
                totals.roots += counts.roots;
            }
            elapsed
        });
        log(format_args!(
            "GLENDA:GO_LOAD {kind} generation={generation} width={width} task_bytes={task_bytes} frame_bytes={frame_bytes} ticket_bytes={ticket_bytes} roots={} allocated={} reparks={} released={}",
            totals.roots, totals.allocated, totals.reparks, totals.released
        ));
    }
    require(e.retire().is_ok() && c.channel == 31);
    c.parent = 0;
    c.child = 0;
}
