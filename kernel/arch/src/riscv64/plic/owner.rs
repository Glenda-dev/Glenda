//! One pre-mount admission, before user dispatch or shared-policy work.
//! The initiating CPU lends the exclusive driver and service page until the
//! selected CPU has retired both temporary roots and returned an SBI IPI.
use super::{Result, volume};
use crate::{
    machine,
    paging::{PAGE, Tables},
    platform::{detail, fail, options},
};
use core::{
    arch::asm,
    sync::atomic::{AtomicUsize, Ordering::*},
};
use glenda_core::boot::{BOOTSTRAP, BootInfo, IMAGE, MMIO};
use spin::Once;

const IDLE: usize = 0;
const READY: usize = 1;
const RUNNING: usize = 2;
const DONE: usize = 3;
const CLOSED: usize = 4;
static STATE: AtomicUsize = AtomicUsize::new(IDLE);
static WIDTH: AtomicUsize = AtomicUsize::new(0);
static PLAN: Once<Result<Plan>> = Once::new();
static OUTCOME: Once<Result<()>> = Once::new();

pub(crate) struct Plan {
    index: usize,
    hart: u64,
    origin: u64,
    resident: u64,
    controller: u64,
    hz: u64,
    va: u64,
    bytes: u64,
}

fn build(boot: &BootInfo<'_>, tables: &mut Tables) -> Result<Plan> {
    let mut target = None;
    for option in options().text.split_ascii_whitespace() {
        if let Some(value) = option.strip_prefix("glenda.blk.cpu=") {
            let id = value.parse::<usize>().map_err(|_| "invalid root CPU")?;
            if target.replace(id).is_some() {
                return Err("duplicate root CPU");
            }
        }
    }
    create(boot, tables, target, false)
}

fn create(
    boot: &BootInfo<'_>,
    tables: &mut Tables,
    target: Option<usize>,
    runtime: bool,
) -> Result<Plan> {
    let cpu = boot
        .cpus()
        .find(|cpu| {
            cpu.flags & 2 != 0 && target.map_or(cpu.flags == 3, |i| i == cpu.index as usize)
        })
        .ok_or("root CPU unavailable")?;
    let index = cpu.index as usize;
    let hw = crate::hardware::inventory();
    let p = hw
        .controller(index, cpu.hwid)
        .ok_or("root context unavailable")?;
    let disk = hw.devices[0]
        .filter(|d| d.id == 2 && d.transport == glenda_boot_options::hardware::MMIO && d.irq != 0)
        .ok_or("root IRQ unavailable")?;
    let stack = if cpu.flags == 3 {
        boot.first_stack()
    } else {
        cpu.stack_top - cpu.stack_bytes..cpu.stack_top
    };
    let grant = boot
        .memory()
        .find(|r| {
            r.kind == BOOTSTRAP
                && r.flags == 3
                && r.va <= stack.start
                && stack.end <= r.va + r.bytes
        })
        .ok_or("root IRQ stack")?;
    let begin = tables.bytes_used();
    let root = tables.allocate()?;
    let va = tables.page_va(root)?;
    let mapped = (|| {
        // Start from an empty root. In particular never copy the resident
        // upper half, user tables, another hart's context or its stack.
        for r in boot
            .memory()
            .filter(|r| r.kind == IMAGE || (r.kind == MMIO && r.va == crate::platform::UART))
        {
            tables.map(root, r.va, r.pa, r.bytes, r.flags, r.attr)?;
        }
        if !runtime {
            tables.map(
                root,
                stack.start,
                grant.pa + (stack.start - grant.va),
                stack.end - stack.start,
                3,
                0,
            )?;
        }
        for r in [p.priority, p.enable, p.context, disk.regions[0]] {
            let addr = r.va & !(PAGE - 1);
            let frame = r.pa & !(PAGE - 1);
            if !boot.memory().any(|m| {
                m.kind == MMIO
                    && m.attr == 2
                    && m.flags == 3
                    && m.va <= addr
                    && addr + PAGE <= m.va + m.bytes
                    && m.pa + (addr - m.va) == frame
            }) {
                return Err("ungranted root IRQ page");
            }
            if r != disk.regions[0]
                && tables
                    .lookup(tables.root, addr)
                    .map_err(|_| "service IRQ walk")?
                    .0
                    != 0
            {
                return Err("controller in service root");
            }
            tables.map(root, addr, frame, PAGE, 3, 2)?;
        }
        Ok(())
    })();
    let bytes = tables.bytes_used() - begin;
    if let Err(e) = mapped {
        erase(va, bytes);
        return Err(e);
    }
    Ok(Plan {
        index,
        hart: cpu.hwid,
        origin: boot.boot_cpu(),
        resident: tables.root,
        controller: root,
        hz: boot.clock_hz(),
        va,
        bytes,
    })
}

fn erase(va: u64, bytes: u64) {
    // SAFETY: stage uses a fresh monotonic arena. This exact allocation
    // interval holds only IRQ tables and no CPU can still walk this root.
    unsafe {
        core::ptr::write_bytes(va as *mut u8, 0, bytes as usize);
        for offset in (0..bytes).step_by(8) {
            if ((va + offset) as *const u64).read_volatile() != 0 {
                fail("root IRQ table erase");
            }
        }
    }
}

// Covers errors between stage and session, including module initialization.
pub(crate) struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        discard()
    }
}

#[must_use]
pub(crate) fn prepare(boot: &BootInfo<'_>, tables: &mut Tables) -> Cleanup {
    if options()
        .text
        .split_ascii_whitespace()
        .any(|w| w == "glenda.blk.irq=1")
    {
        PLAN.call_once(|| build(boot, tables));
    }
    Cleanup
}

pub(crate) fn discard() {
    if let Some(Ok(plan)) = PLAN.get() {
        match STATE.swap(CLOSED, AcqRel) {
            IDLE | DONE => {
                erase(plan.va, plan.bytes);
                detail(format_args!(
                    "GLENDA:ROOT_CONTEXT cpu={} hart={} retired=1 zeroed=1 bytes={}",
                    plan.index, plan.hart, plan.bytes
                ));
            }
            CLOSED => (),
            _ => fail("live root IRQ tables"),
        }
    }
}

fn execute(plan: &Plan, width: u64) -> Result<()> {
    volume::run(plan.controller, plan.index, plan.hart, plan.hz, |reader| {
        crate::resident::irq_preload(width, reader)
    })
}

pub(crate) fn start(width: u64) -> Result<()> {
    let plan = PLAN
        .get()
        .ok_or("root IRQ not prepared")?
        .as_ref()
        .map_err(|e| *e)?;
    if machine::root() != plan.resident || STATE.load(Acquire) != IDLE {
        return Err("root IRQ reentry");
    }
    let result = if plan.hart == plan.origin {
        STATE.store(RUNNING, Release);
        let r = execute(plan, width);
        STATE.store(DONE, Release);
        r
    } else {
        // The completion SSIP must belong to this admission. Do not steal
        // another pending notification or replace another timer owner.
        let (sip, sie, sstatus): (u64, u64, u64);
        // SAFETY: Read-only local supervisor CSRs.
        unsafe {
            asm!("csrr {}, sip", "csrr {}, sie", "csrr {}, sstatus",
                 out(reg) sip, out(reg) sie, out(reg) sstatus, options(nostack))
        }
        if (sip | sstatus) & 2 != 0 || sie != 0 {
            return Err("root IRQ join busy");
        }
        let deadline = machine::ticks()
            .checked_add(plan.hz.checked_mul(120).ok_or("root join timeout")?)
            .ok_or("root join timeout")?;
        machine::arm_timer(deadline)?;
        WIDTH.store(width as usize, Relaxed);
        STATE.store(READY, Release);
        // SAFETY: No prior SSIP sender survives startup. The target sends
        // precisely once, after retiring its translations. Keep SIE clear.
        unsafe { asm!("csrsi sie, 2", options(nostack)) }
        loop {
            let sip: u64;
            // SAFETY: Local supervisor state only.
            unsafe { asm!("csrr {}, sip",out(reg)sip,options(nostack)) }
            if sip & 2 != 0 {
                break;
            }
            if machine::ticks() >= deadline {
                fail("root IRQ join timeout");
            }
            // SAFETY: SBI timer and supervisor software interrupts wake WFI.
            unsafe { asm!("wfi", options(nostack)) }
        }
        // SAFETY: Consume this transfer's sole completion IPI.
        unsafe { asm!("csrci sip, 2", "fence rw,rw", options(nostack)) }
        machine::stop_timer().unwrap_or_else(|e| fail(e));
        while STATE.load(Acquire) != DONE {
            if machine::ticks() >= deadline {
                fail("root IRQ join receipt");
            }
            core::hint::spin_loop();
        }
        *OUTCOME
            .get()
            .unwrap_or_else(|| fail("root IRQ missing receipt"))
    };
    discard();
    result
}

/// Called only during pre-dispatch CPU enrollment, after the startup
/// trampoline has verified the physical identity and restored the kernel root.
pub(crate) fn serve(index: usize, boot: &BootInfo<'_>, root: u64) {
    if STATE.load(Acquire) != READY {
        return;
    }
    let Some(Ok(plan)) = PLAN.get() else {
        fail("root IRQ plan")
    };
    if index != plan.index {
        return;
    }
    if !boot
        .cpus()
        .nth(index)
        .is_some_and(|c| c.hwid == plan.hart && c.flags == 2)
        || machine::root() != root
        || plan.origin != boot.boot_cpu()
        || STATE
            .compare_exchange(READY, RUNNING, AcqRel, Acquire)
            .is_err()
    {
        fail("root IRQ enrollment");
    }
    machine::activate(plan.resident, 0);
    let result = execute(plan, WIDTH.load(Relaxed) as u64);
    machine::activate(root, 0);
    if machine::root() != root {
        fail("root IRQ return");
    }
    OUTCOME.call_once(|| result);
    if !sbi_rt::send_ipi(sbi_rt::HartMask::from_mask_base(1, plan.origin as usize)).is_ok() {
        fail("root IRQ IPI");
    }
    STATE.store(DONE, Release);
}

impl crate::resident::block_irq::Route for Plan {
    const ID_NAME: &'static str = "hart";

    fn available(_: &BootInfo<'_>, cpu: glenda_core::boot::Cpu) -> bool {
        crate::hardware::inventory()
            .controller(cpu.index as usize, cpu.hwid)
            .is_some()
    }
    fn bind(
        boot: &BootInfo<'_>,
        tables: &mut Tables,
        cpu: glenda_core::boot::Cpu,
        _forward: bool,
    ) -> Result<Self> {
        create(boot, tables, Some(cpu.index as usize), true)
    }
    fn hardware_id(&self) -> u64 {
        self.hart
    }
    fn owns_cpu(&self) -> bool {
        machine::root() == self.resident
    }
    fn transfer(&self, op: u64, offset: u64, key: u64) -> Result<(i64, u64, u64)> {
        let mut outcome = None;
        volume::with_route(
            self.controller,
            self.index,
            self.hart,
            self.hz,
            false,
            |reader| {
                let status =
                    reader.transfer(key, |tag| crate::resident::irq_transfer(op, offset, tag))?;
                outcome = Some((status, reader.vectors, reader.sleeps));
                Ok(())
            },
        )?;
        outcome.ok_or("missing block IRQ result")
    }
    fn erase(&self) -> u64 {
        erase(self.va, self.bytes);
        self.bytes
    }
}
