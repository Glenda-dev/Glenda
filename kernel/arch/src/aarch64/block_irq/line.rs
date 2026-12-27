//! The serialized worker owns the distributor while on the IRQ root.
//! No distributor borrow survives a root change.
use super::{DIST, Gicd, Plan, Result, vector};
use arm_gic::{
    IntId, InterruptGroup, Trigger, UniqueMmioPointer,
    gicv3::{GicCpuInterface, GicDistributor, Group},
};
use core::{arch::asm, mem::offset_of, ptr::NonNull};
use glenda_core::{
    cspace::Space,
    invoke::{INVOKE, Reply, Request, UNSUPPORTED},
    ipc::{Notification, Wait},
    irq::{Hardware, IRQ, QUARANTINED, Source},
};
type Hw<T> = core::result::Result<T, i64>;

fn barrier() {
    // SAFETY: finish MMIO writes before changing GIC or translation state.
    unsafe { asm!("dsb sy", "isb", options(nostack)) }
}
struct Line {
    irq: u32,
    mpidr: u64,
    device: u64,
    binding: u64,
}
impl Line {
    fn checked(&self, id: u64, binding: u64) -> Hw<()> {
        if self.binding == 0 || self.binding != binding || id != u64::from(self.irq) {
            return Err(QUARANTINED);
        }
        Ok(())
    }
    fn distributor(&mut self) -> GicDistributor<'_> {
        // SAFETY: the service loan excludes other distributor users. GICD
        // was checked against the firmware grant before building this root.
        let ptr = unsafe { UniqueMmioPointer::new(NonNull::new(DIST as *mut Gicd).unwrap()) };
        GicDistributor::new(ptr)
    }
    fn id(&self) -> IntId {
        IntId::spi(self.irq - 32)
    }
    fn word(&self, offset: usize) -> *mut u32 {
        (DIST + offset as u64 + 4 * u64::from(self.irq / 32)) as *mut u32
    }
    fn bit(&self, offset: usize) -> bool {
        // SAFETY: aligned GICD bitmap register for the validated SPI.
        unsafe { self.word(offset).read_volatile() & (1 << (self.irq % 32)) != 0 }
    }
    fn status(&self) -> u32 {
        // SAFETY: aligned granted VirtIO MMIO InterruptStatus.
        unsafe { ((self.device + 0x60) as *const u32).read_volatile() & 3 }
    }
    fn idle(&self) -> bool {
        !self.bit(offset_of!(Gicd, isenabler))
            && !self.bit(offset_of!(Gicd, isactiver))
            && self.status() == 0
    }
    fn toggle(&mut self, enabled: bool) -> Hw<()> {
        let id = self.id();
        let mut d = self.distributor();
        d.enable_interrupt(id, enabled).map_err(|_| QUARANTINED)?;
        d.wait_for_pending_write();
        barrier();
        Ok(())
    }
}
impl Hardware for Line {
    fn online(&self, cpu: u64) -> bool {
        cpu == self.mpidr
    }
    fn bind(&mut self, id: u64, cpu: u64, trigger: u64, binding: u64) -> Hw<()> {
        if !self.online(cpu)
            || self.binding != 0
            || id != u64::from(self.irq)
            || trigger != 0
            || self.irq - 32 >= self.distributor().typer().num_spis()
        {
            return Err(UNSUPPORTED);
        }
        if !self.idle() {
            return Err(QUARANTINED);
        }
        // Polling during preload may leave a latched edge, but no outstanding
        // command. Only this disabled, inactive SPI may be cleared before bind.
        if self.bit(offset_of!(Gicd, ispendr)) {
            // SAFETY: W1C the owned INTID only, with no live distributor borrow.
            unsafe {
                self.word(offset_of!(Gicd, icpendr))
                    .write_volatile(1 << (self.irq % 32))
            }
            barrier();
            if self.bit(offset_of!(Gicd, ispendr)) {
                return Err(QUARANTINED);
            }
        }
        let spi = self.id();
        let mut d = self.distributor();
        d.set_group(spi, Group::Group1NS).map_err(|_| QUARANTINED)?;
        d.set_routing(spi, Some(cpu)).map_err(|_| QUARANTINED)?;
        d.set_trigger(spi, Trigger::Edge).map_err(|_| QUARANTINED)?;
        d.set_interrupt_priority(spi, 0x20)
            .map_err(|_| QUARANTINED)?;
        d.wait_for_pending_write();
        barrier();
        self.binding = binding;
        Ok(())
    }
    fn enable(&mut self, id: u64, b: u64) -> Hw<bool> {
        self.checked(id, b)?;
        self.toggle(true)?;
        Ok(false)
    }
    fn mask(&mut self, id: u64, b: u64) -> Hw<()> {
        self.checked(id, b)?;
        self.toggle(false)
    }
    fn eoi(&mut self, id: u64, b: u64) -> Hw<()> {
        self.checked(id, b)?;
        let status = self.status();
        if status != 0 {
            // SAFETY: aligned granted VirtIO MMIO InterruptACK.
            unsafe { ((self.device + 0x64) as *mut u32).write_volatile(status) }
        }
        barrier();
        GicCpuInterface::end_interrupt(self.id(), InterruptGroup::Group1);
        barrier();
        if status & 1 == 0 {
            return Err(QUARANTINED);
        }
        Ok(())
    }
    fn drain(&mut self, id: u64, b: u64) -> Hw<()> {
        self.checked(id, b)?;
        if !self.idle() || self.bit(offset_of!(Gicd, ispendr)) {
            return Err(QUARANTINED);
        }
        Ok(())
    }
    fn route(&mut self, _: u64, _: u64, _: u64, _: u64) -> Hw<()> {
        Err(UNSUPPORTED)
    }
    fn unbind(&mut self, id: u64, b: u64) -> Hw<()> {
        self.drain(id, b)?;
        let spi = self.id();
        let mut d = self.distributor();
        d.set_trigger(spi, Trigger::Level)
            .map_err(|_| QUARANTINED)?;
        d.wait_for_pending_write();
        barrier();
        self.binding = 0;
        Ok(())
    }
}
const OWNER: u64 = 1;
const SOURCE: u64 = 1;
const NOTIFY: u64 = 2;
const EVENT: u64 = 1;
pub(crate) struct Route {
    line: Line,
    source: Source,
    space: Space<2>,
    notification: Notification<1>,
    binding: u64,
    seq: u64,
}

pub(super) fn bind(plan: &Plan) -> Result<Route> {
    let id = u64::from(plan.irq);
    let oid = 0x4749_4300_0000_0000 | id;
    let notify = 0x4749_4e00_0000_0000 | id;
    let mut space = Space::new(1);
    space
        .install(SOURCE, oid, 4, IRQ, true)
        .map_err(|_| "GIC CSpace")?;
    space
        .install(NOTIFY, notify, 7, (1 << 12) | (1 << 13), true)
        .map_err(|_| "GIC Notification")?;
    let mut route = Route {
        space,
        source: Source::new(oid, id, 1, 1).map_err(|_| "GIC source")?,
        line: Line {
            irq: plan.irq,
            mpidr: plan.mpidr,
            device: plan.device,
            binding: 0,
        },
        notification: Notification::new(notify),
        binding: 0,
        seq: 0,
    };
    let Reply(0, binding, 0) = route.call(0x420, [NOTIFY, EVENT, plan.mpidr, 0]) else {
        return Err("GIC IrqBind");
    };
    route.binding = binding;
    if route.call(0x421, [binding, 0, 0, 0]) != Reply(0, 0, 0) {
        return Err("GIC IrqEnable");
    }
    Ok(route)
}
impl Route {
    fn call(&mut self, method: u64, args: [u64; 4]) -> Reply {
        self.source.invoke(
            &mut self.space,
            OWNER,
            Request {
                number: INVOKE,
                handle: SOURCE,
                method,
                args,
            },
            &mut self.notification,
            EVENT,
            &mut self.line,
        )
    }
    fn cut(&mut self, method: u64) -> Result<Reply> {
        let Reply(-16, t, 0) = self.call(method, [self.binding, 0, 0, 0]) else {
            return Err("GIC ticket");
        };
        self.source
            .progress(&mut self.space, &mut self.line)
            .map_err(|_| "GIC progress")?;
        self.space.finish_reply(OWNER, t).map_err(|_| "GIC Finish")
    }

    pub(super) fn drain(mut self) -> Result<()> {
        if self.cut(0x423)? != Reply(0, self.seq, 0)
            || self.cut(0x425)? != Reply(0, 0, 0)
            || self.line.binding != 0
        {
            return Err("GIC drain");
        }
        Ok(())
    }
    pub(super) fn ack(&mut self, more: bool) -> Result<()> {
        if self.call(0x422, [self.binding, self.seq, u64::from(more), 0]) != Reply(0, self.seq, 0) {
            return Err("GIC ack");
        }
        Ok(())
    }
    pub(super) fn deliver(&mut self, deadline: u64) -> Result<u64> {
        let waits = vector::claim(self.line.id(), deadline)?;
        self.source
            .interrupt(
                &self.space,
                &mut self.notification,
                self.binding,
                &mut self.line,
            )
            .map_err(|_| "GIC delivery")?;
        self.confirm()?;
        Ok(waits)
    }
    fn confirm(&mut self) -> Result<()> {
        let b = self.binding;
        let Ok(Wait::Ready(Reply(0, EVENT, _))) =
            self.notification
                .wait(&self.space, NOTIFY, self.seq + 1, EVENT, 0, 0)
        else {
            return Err("GIC notification");
        };
        self.seq += 1;
        if self.call(0x426, [b, 0, 0, 0]) != Reply(0, self.seq, 3) {
            return Err("GIC IrqStatus");
        }
        Ok(())
    }
}
