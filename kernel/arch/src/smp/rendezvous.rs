//! A bounded, two-round handshake before each secondary parks. Only the
//! secondary reads its RX.Control and performs the service calculation.
//! This is a boot diagnostic. No sibling inherits the boot CPU's budget.
use crate::{machine, platform::fail};
use core::sync::atomic::{AtomicU8, Ordering};
use glenda_core::{
    boot::BootInfo,
    cspace::{AGAIN, BUSY, STALE, Space},
    invoke::Reply,
    ipc::{AcceptCall, CallTarget, Caller, Channel, Control, Receiver},
};
use spin::{Mutex, MutexGuard, Once};

const READY: u8 = 1;
const SENT: u8 = 2;
const REPLIED: u8 = 3;
const NEXT: u8 = 4;
const ORIGIN: Caller = Caller {
    thread_oid: 13,
    exec_gen: 1,
    address_oid: 0,
};
const ARGS: [u64; 4] = [7, 11, 22, 33];
static PHASE: AtomicU8 = AtomicU8::new(0);
static STATE: Once<Mutex<Exchange>> = Once::new();

struct Exchange {
    channel: Channel<'static, 8, 4>,
    receiver: Space<4>,
    token: Option<AcceptCall>,
    control: Control,
    registers: Reply,
}

pub(super) fn prepare() -> Result<(), i64> {
    static STORAGE: Mutex<(Space<4>, u64)> = Mutex::new((Space::new(1), 0));
    let (sender, replies) = MutexGuard::leak(STORAGE.try_lock().ok_or(BUSY)?);
    sender.install(1, 7, 6, 1 << 10, false)?;
    let mut admin = Space::<4>::new(1);
    admin.install(1, 7, 6, 16 | 1 << 15, false)?;
    admin.install(2, 9, 4, 1 << 15, false)?;
    let mut receiver = Space::<4>::new(1);
    receiver.install(1, 7, 6, 1 << 11, false)?;
    let mut channel = Channel::new(sender, 12, 7, 1, replies, 8, 8)?;
    channel.bind_receiver(&admin, 1, 2, 9, &mut receiver)?;
    STATE.call_once(|| {
        Mutex::new(Exchange {
            channel,
            receiver,
            token: None,
            control: [0; 1024],
            registers: Reply(0, 0, 0),
        })
    });
    Ok(())
}

fn exchange() -> MutexGuard<'static, Exchange> {
    STATE.get().expect("cross-CPU Call storage").lock()
}

fn subject(space: &Space<4>, index: usize) -> Receiver<'_, 4> {
    Receiver {
        space,
        h: 1,
        principal: 0x100 + index as u64,
        instance: 1,
    }
}

fn now(boot: BootInfo<'_>) -> u64 {
    boot.now_ns(machine::ticks())
}

fn wait(phase: u8, boot: BootInfo<'_>) {
    let start = machine::ticks();
    while PHASE.load(Ordering::Acquire) != phase {
        if machine::ticks().wrapping_sub(start) >= boot.clock_hz().saturating_mul(5) {
            fail("secondary Call timeout");
        }
        core::hint::spin_loop();
    }
}

/// The boot CPU runs this once for each hardware-verified sibling.
pub(super) fn send(index: usize, boot: BootInfo<'_>) -> Result<(), i64> {
    let event = exchange().channel.cursors().3;
    for early in [false, true] {
        wait(READY, boot);
        let id = {
            let mut state = exchange();
            let Exchange {
                channel,
                receiver,
                token,
                control,
                registers,
            } = &mut *state;
            let token = token.take().ok_or(STALE)?;
            let mut candidates = [CallTarget {
                token,
                receiver: subject(receiver, index),
                cpu: index as u32,
                until: 0,
                output: control,
            }];
            let time = now(boot);
            if channel.call(1, ARGS, ORIGIN, time, &mut candidates) != Err(AGAIN) {
                fail("Call accepted without execution permit");
            }
            candidates[0].until = time.saturating_add(1_000_000_000);
            let delivered = channel.call(1, ARGS, ORIGIN, time, &mut candidates)?;
            if delivered.cpu as usize != index || delivered.token != token {
                fail("wrong Call receiver");
            }
            *registers = delivered.registers;
            let id = registers.1;
            if early && channel.resume_call(ORIGIN)? != Reply(-16, id, 2) {
                fail("Call did not return pending");
            }
            id
        };
        PHASE.store(SENT, Ordering::Release);
        wait(REPLIED, boot);
        {
            let mut state = exchange();
            let channel = &mut state.channel;
            let result = if early {
                channel
                    .collect_call(ORIGIN, 1, id, 0, now(boot))?
                    .ok_or(STALE)?
            } else {
                channel.resume_call(ORIGIN)?
            };
            if result != Reply(0, 0, 66)
                || channel.cursors() != (0, 0, 0, event + u64::from(early))
                || channel.collect_call(ORIGIN, 1, id, 0, now(boot)) != Err(STALE)
            {
                fail("cross-CPU Call settlement");
            }
        }
        PHASE.store(NEXT, Ordering::Release);
    }
    Ok(())
}

pub(super) fn serve(index: usize, boot: BootInfo<'_>) -> Result<(), i64> {
    for round in 0..2 {
        if round != 0 {
            wait(NEXT, boot);
        }
        {
            let mut state = exchange();
            let Exchange {
                channel,
                receiver,
                token,
                ..
            } = &mut *state;
            let time = now(boot);
            *token = Some(channel.accept_call(
                subject(receiver, index),
                time.saturating_add(5_000_000_000),
                time,
            )?);
        }
        PHASE.store(READY, Ordering::Release);
        wait(SENT, boot);
        {
            let mut state = exchange();
            let Exchange {
                channel,
                receiver,
                registers,
                control,
                ..
            } = &mut *state;
            let r = subject(receiver, index);
            let word = |n: usize| u64::from_le_bytes(control[n * 8..n * 8 + 8].try_into().unwrap());
            let id = word(4);
            if *registers != Reply(0, id, 7)
                || id == 0
                || &control[..8] != b"GIC1\x01\0\0\0"
                || word(1) != 0x0001_0080_0000_0615
                || [
                    word(2),
                    word(3),
                    word(5),
                    word(6),
                    word(7),
                    word(8),
                    word(9),
                    word(10),
                    word(11),
                ] != [0, 0, 0, 12, 1, 13, 1, 0, 1]
                || [word(12), word(13), word(14), word(15)] != ARGS
                || channel.check(r, id, now(boot))? != Reply(0, 0, u64::MAX)
            {
                fail("cross-CPU Call record");
            }
            let sum = word(13) + word(14) + word(15);
            channel.reply(r, id, 0, sum, 0, None)?;
            if channel.reply(r, id, 0, sum, 0, None) != Err(STALE) {
                fail("duplicate cross-CPU reply");
            }
        }
        PHASE.store(REPLIED, Ordering::Release);
    }
    Ok(())
}
