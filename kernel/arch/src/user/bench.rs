//! A single diagnostic CPU records entry-to-entry cycles. Read the same
//! timer already needed for permit accounting and print only after teardown.
use super::{AtomicU64, Ordering, Request, fail, log};
use glenda_core::ipc::native::TAGGED_SEND_HANDLE;

const WARMUP: usize = 16;
const MEASURED: usize = 128;
const MODES: [&str; 4] = ["short", "call", "call", "short"];
// One additional entry closes the last measured interval in each block.
pub(super) const ROUNDS: usize = WARMUP + MEASURED + 1;
static TICKS: [[AtomicU64; MEASURED]; 4] = [const { [const { AtomicU64::new(0) }; MEASURED] }; 4];

pub(super) fn observe(previous: &mut u64, index: usize, now: u64, req: Request) {
    let (block, step) = (index / ROUNDS, index % ROUNDS);
    let (method, end) = match block {
        0 | 3 => (0x60d, 41),
        1 | 2 => (0x60f, 0),
        _ => fail("too many IPC rounds"),
    };
    if req.handle != TAGGED_SEND_HANDLE || req.method != method || req.args != [3, 10, 20, end] {
        fail("IPC benchmark sequence");
    }
    if step > WARMUP {
        let elapsed = now
            .checked_sub(*previous)
            .unwrap_or_else(|| fail("IPC counter reversed"));
        TICKS[block][step - WARMUP - 1].store(elapsed, Ordering::Relaxed);
    }
    *previous = now;
}

pub(super) fn report(hz: u64, deliveries: u16) {
    if usize::from(deliveries) != 4 + MODES.len() * ROUNDS {
        fail("missing IPC rounds");
    }
    log(format_args!(
        "GLENDA:IPC_BENCH hz={hz} warmup={WARMUP} samples={MEASURED} rounds={ROUNDS}"
    ));
    for (block, (mode, ticks)) in MODES.iter().zip(TICKS.iter()).enumerate() {
        for (row, chunk) in ticks.as_chunks::<8>().0.iter().enumerate() {
            let [a, b, c, d, e, f, g, h] =
                chunk.each_ref().map(|value| value.load(Ordering::Relaxed));
            if [a, b, c, d, e, f, g, h].contains(&0) {
                fail("missing IPC measurement");
            }
            log(format_args!(
                "GLENDA:IPC_TICKS block={block} mode={mode} row={row} ticks={a},{b},{c},{d},{e},{f},{g},{h}"
            ));
        }
    }
    log(format_args!("GLENDA:IPC_END deliveries={deliveries}"));
}
