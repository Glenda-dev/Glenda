//! An exclusive block SPI in the current worker's GICv3 CPU interface.
//! Only an explicit preload or runtime split operation lends
//! the CPU to this root, on a serialized private kernel-image stack.
use super::spi::DIST;
use crate::{
    machine,
    paging::{PAGE, Tables},
    platform::{detail, fail, options},
};
use arm_gic::gicv3::registers::Gicd;
use core::{arch::asm, sync::atomic::AtomicUsize};
use glenda_core::boot::{BootInfo, IMAGE, MMIO};
use spin::Once;
type Result<T> = core::result::Result<T, &'static str>;
#[path = "block_irq/line.rs"]
mod line;
#[path = "block_irq/preload.rs"]
pub(crate) mod preload;
#[path = "block_irq/vector.rs"]
mod vector;

pub(crate) struct Plan {
    resident: u64,
    controller: u64,
    low: u64,
    mpidr: u64,
    hz: u64,
    irq: u32,
    device: u64,
    va: u64,
    bytes: u64,
}
const DIST_SIZE: u64 = size_of::<Gicd>() as u64;

fn available(boot: &BootInfo<'_>) -> bool {
    !machine::at_el2()
        && boot
            .memory()
            .any(|m| m.kind == MMIO && m.va == DIST && m.bytes >= DIST_SIZE)
        && crate::hardware::inventory().devices[0].is_some_and(|d| d.irq != 0)
}
fn create(boot: &BootInfo<'_>, tables: &mut Tables, index: usize, mpidr: u64) -> Result<Plan> {
    let hw = crate::hardware::inventory();
    let disk = hw.devices[0]
        .filter(|d| {
            d.id == 2
                && d.transport == glenda_boot_options::hardware::MMIO
                && (32..1020).contains(&d.irq)
        })
        .ok_or("block SPI unavailable")?;
    if !available(boot) || hw.devices[1..].iter().flatten().any(|d| d.irq == disk.irq) {
        return Err("exclusive GIC route unavailable");
    }
    let dist = boot
        .memory()
        .find(|m| {
            m.kind == MMIO && m.va == DIST && m.bytes >= DIST_SIZE && m.flags == 3 && m.attr == 2
        })
        .ok_or("GICD grant")?;
    let r = disk.regions[0];
    let addr = r.va & !(PAGE - 1);
    let frame = r.pa & !(PAGE - 1);
    if r.bytes < 0x68
        || r.va - addr + 0x68 > PAGE
        || r.va % 4 != 0
        || r.va - addr != r.pa - frame
        || !boot.memory().any(|m| {
            m.kind == MMIO
                && m.attr == 2
                && m.flags == 3
                && m.va <= addr
                && addr + PAGE <= m.va + m.bytes
                && m.pa + (addr - m.va) == frame
        })
    {
        return Err("block IRQ grant");
    }
    for off in (0..DIST_SIZE).step_by(PAGE as usize) {
        if tables
            .lookup(tables.root, DIST + off)
            .map_err(|_| "GIC service walk")?
            .0
            != 0
        {
            return Err("GICD in service root");
        }
    }
    let begin = tables.bytes_used();
    let root = tables.allocate()?;
    let va = tables.page_va(root)?;
    let mapped = (|| {
        for r in boot
            .memory()
            .filter(|r| r.kind == IMAGE || (r.kind == MMIO && r.va == crate::platform::UART))
        {
            tables.map(root, r.va, r.pa, r.bytes, r.flags, r.attr)?;
        }
        tables.map(root, DIST, dist.pa, DIST_SIZE, 3, 2)?;
        // Adjacent 512-byte transports can occupy this same hardware page.
        // Line accesses only InterruptStatus and InterruptACK for this grant.
        tables.map(root, addr, frame, PAGE, 3, 2)?;
        Ok(())
    })();
    let bytes = tables.bytes_used() - begin;
    if let Err(e) = mapped {
        erase(va, bytes);
        return Err(e);
    }
    detail(format_args!(
        "GLENDA:GIC_LANE cpu={index} mpidr={mpidr} irq={} private={bytes}",
        disk.irq
    ));
    Ok(Plan {
        resident: tables.root,
        controller: root,
        low: tables.low,
        mpidr,
        hz: boot.clock_hz(),
        irq: disk.irq,
        device: r.va,
        va,
        bytes,
    })
}

fn owner(plan: &Plan) -> bool {
    let (mpidr, daif): (u64, u64);
    // SAFETY: snapshot of the current non-secure EL1 interface.
    unsafe { asm!("mrs {},mpidr_el1","mrs {},daif",out(reg)mpidr,out(reg)daif,options(nostack)) }
    mpidr & 0xff00_ffffff == plan.mpidr && daif & 128 != 0 && machine::root() == plan.resident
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

fn transfer(plan: &Plan, op: u64, offset: u64, key: u64) -> Result<(i64, u64, u64)> {
    split(plan, |collect| {
        let tag = if collect {
            0x4342_0000_0000_0000
        } else {
            0x5342_0000_0000_0000
        };
        crate::resident::irq_transfer(op, offset, tag | key)
    })
}

fn split(plan: &Plan, mut call: impl FnMut(bool) -> i64) -> Result<(i64, u64, u64)> {
    let (low, timer): (u64, u64);
    // SAFETY: preserve the caller's TTBR0. Only an idle timer can be lent.
    unsafe {
        asm!("mrs {},ttbr0_el1","mrs {},cntp_ctl_el0",out(reg)low,out(reg)timer,options(nostack))
    }
    if timer & 1 != 0 || !owner(plan) {
        return Err("block CPU busy");
    }
    let deadline = machine::ticks()
        .checked_add(plan.hz.checked_mul(15).ok_or("IO clock")?)
        .ok_or("IO deadline")?;
    let mut vectors = 0;
    let mut waits = 0;
    machine::activate(plan.controller, plan.low);
    let mut route = line::bind(plan).unwrap_or_else(|e| fail(e));
    machine::activate(plan.resident, low);
    let mut status = call(false);
    machine::activate(plan.controller, plan.low);
    if status >= 0 {
        fail("unconfirmed IO submit")
    }
    // A submitted command owns the queue and grant until hardware retirement.
    // Never return the loan to polling on an ambiguous completion.
    while status == -115 {
        waits += route.deliver(deadline).unwrap_or_else(|e| fail(e));
        vectors += 1;
        machine::activate(plan.resident, low);
        status = call(true);
        machine::activate(plan.controller, plan.low);
        route.ack(status == -115).unwrap_or_else(|e| fail(e));
    }
    route.drain().unwrap_or_else(|e| fail(e));
    machine::activate(plan.resident, low);
    Ok((status, vectors, waits))
}

impl crate::resident::block_irq::Route for Plan {
    const ID_NAME: &'static str = "mpidr";

    fn available(boot: &BootInfo<'_>, _: glenda_core::boot::Cpu) -> bool {
        available(boot)
    }
    fn bind(
        boot: &BootInfo<'_>,
        tables: &mut Tables,
        cpu: glenda_core::boot::Cpu,
        _forward: bool,
    ) -> Result<Self> {
        create(boot, tables, cpu.index as usize, cpu.hwid)
    }
    fn hardware_id(&self) -> u64 {
        self.mpidr
    }
    fn owns_cpu(&self) -> bool {
        owner(self)
    }
    fn transfer(&self, op: u64, offset: u64, key: u64) -> Result<(i64, u64, u64)> {
        transfer(self, op, offset, key)
    }
    fn erase(&self) -> u64 {
        erase(self.va, self.bytes);
        self.bytes
    }
}
