//! Exclusive initialization interval. The PLIC is *not* in the resident
//! service address space. Only the selected hart visits its temporary IRQ
//! root; the CPU stack and kernel text are identical under both roots.
use super::{Result, Route, bind, read};
use crate::machine;
use core::arch::asm;
use glenda_core::invoke::Reply;

const IN_PROGRESS: i64 = -115;
const SUBMIT: u64 = 0x3149_5247_0000_0000;
const COLLECT: u64 = 0x3143_5247_0000_0000;

pub(crate) struct Reader {
    supervisor: u64,
    resident: u64,
    route: Route,
    hz: u64,
    pub(super) vectors: u64,
    pub(super) sleeps: u64,
    batches: u64,
}

pub(crate) fn run(
    supervisor: u64,
    index: usize,
    hart: u64,
    hz: u64,
    work: impl FnOnce(&mut Reader) -> Result<()>,
) -> Result<()> {
    with_route(supervisor, index, hart, hz, true, work)
}

pub(super) fn with_route(
    supervisor: u64,
    index: usize,
    hart: u64,
    hz: u64,
    report: bool,
    work: impl FnOnce(&mut Reader) -> Result<()>,
) -> Result<()> {
    let resident = machine::root();
    let enabled: u64;
    // SAFETY: Before any user dispatch, the boot timer and RNG are retired.
    unsafe { asm!("csrr {}, sie", out(reg)enabled,options(nostack)) }
    if enabled != 0 || resident == supervisor || supervisor == 0 || hz == 0 {
        return Err("root IRQ owner");
    }
    machine::activate(supervisor, 0);
    let binding = bind(crate::hardware::inventory(), hart, index, 0, 2);
    machine::activate(resident, 0);
    let route = binding?.ok_or("root IRQ unavailable")?;
    let mut reader = Reader {
        supervisor,
        resident,
        route,
        hz,
        vectors: 0,
        sleeps: 0,
        batches: 0,
    };
    let result = work(&mut reader);
    machine::activate(supervisor, 0);
    let irq = reader.route.line.irq;
    let seq = reader.route.seq;
    // If claim/drain cannot be proven, keep the arena and the generation
    // pinned. There must never be a return to the ordinary release path.
    if reader.route.drain(report).is_err() {
        crate::platform::fail("root PLIC retirement");
    }
    machine::activate(resident, 0);
    result?;
    if reader.vectors < reader.batches || seq < reader.vectors {
        return Err("missing root interrupts");
    }
    if report {
        crate::platform::detail(format_args!(
            "GLENDA:ROOT_IRQ hart={hart} irq={irq} batches={} vectors={} seq={seq} waits={} retired=1",
            reader.batches, reader.vectors, reader.sleeps
        ));
    }
    Ok(())
}

impl Reader {
    fn wait(&mut self, deadline: u64) -> Result<()> {
        // One absolute watchdog. WFI executes with SIE clear, so a level
        // asserted between the pending check and WFI cannot be lost.
        machine::arm_timer(deadline)?;
        // SAFETY: The only other local enable is the external line.
        unsafe { asm!("csrs sie, {}",in(reg)512u64,options(nostack)) }
        let pending = loop {
            let sip: u64;
            // SAFETY: Read current supervisor interrupt status.
            unsafe { asm!("csrr {}, sip",out(reg)sip,options(nostack)) }
            if sip & 512 != 0 {
                break true;
            }
            if machine::ticks() >= deadline {
                break false;
            }
            self.sleeps += 1;
            // SAFETY: External IRQ and SBI TIME are locally enabled.
            unsafe { asm!("wfi", options(nostack)) }
        };
        machine::stop_timer()?;
        if !pending {
            return Err("root IRQ timeout");
        }
        self.route.deliver()?;
        self.vectors += 1;
        Ok(())
    }

    pub(crate) fn read(&mut self, width: u64, mut call: impl FnMut(u64) -> i64) -> Result<i64> {
        let deadline = machine::ticks()
            .checked_add(self.hz.checked_mul(15).ok_or("root clock")?)
            .ok_or("root deadline")?;
        if call(SUBMIT | width) != IN_PROGRESS {
            return Err("root IRQ submit");
        }
        self.batches += 1;
        machine::activate(self.supervisor, 0);
        let result = self.collect(deadline, || call(COLLECT | width));
        machine::activate(self.resident, 0);
        result
    }

    pub(super) fn transfer(&mut self, key: u64, mut call: impl FnMut(u64) -> i64) -> Result<i64> {
        let deadline = machine::ticks()
            .checked_add(self.hz.checked_mul(15).ok_or("IO clock")?)
            .ok_or("IO deadline")?;
        let first = call(0x5342_0000_0000_0000 | key);
        if first != IN_PROGRESS {
            return if first < 0 {
                Ok(first)
            } else {
                Err("unconfirmed IO submit")
            };
        }
        self.batches += 1;
        machine::activate(self.supervisor, 0);
        let result = self.collect(deadline, || call(0x4342_0000_0000_0000 | key));
        machine::activate(self.resident, 0);
        result
    }

    fn collect(&mut self, deadline: u64, mut poll: impl FnMut() -> i64) -> Result<i64> {
        let mut claimed = false;
        let mut result = IN_PROGRESS;
        loop {
            if !claimed {
                self.wait(deadline)?;
            }
            self.route.confirm()?;
            if result == IN_PROGRESS {
                machine::activate(self.resident, 0);
                result = poll();
                machine::activate(self.supervisor, 0);
            }
            let binding = self.route.binding;
            let seq = self.route.seq;
            claimed = match self.route.call(0x422, [binding, seq, 1, 0]) {
                Reply(0, n, 0) if n == seq => false,
                Reply(0, n, 1) if n == seq + 1 => true,
                _ => return Err("root IRQ ack"),
            };
            // IRQ masking/EOI in deliver() precedes the used-ring acquire.
            // Check the device level again after enabling the source.
            if result != IN_PROGRESS && !claimed && read(self.route.line.device + 0x60) & 3 == 0 {
                return Ok(result);
            }
            if machine::ticks() >= deadline {
                return Err("root IRQ drain timeout");
            }
        }
    }
}
