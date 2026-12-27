//! The serialized storage lease temporarily owns PCI queue zero and one
//! physical APIC target. Only the private controller root maps MSI-X.
use crate::{
    hardware::msix::Resources,
    machine,
    paging::{PAGE, Tables},
    platform::{detail, fail},
};
use core::arch::asm;
use glenda_boot_options::hardware::{PCI, Q35_PM1A};
use glenda_core::boot::{BootInfo, Cpu, IMAGE, MAX_CPUS, MMIO};
use glenda_interrupt::msix::Message;
type Result<T> = core::result::Result<T, &'static str>;
#[path = "block_irq/line.rs"]
mod line;
pub(super) use line::{VECTOR, glenda_block_vector};

pub(crate) struct Plan {
    resident: u64,
    controller: u64,
    index: usize,
    id: u64,
    hz: u64,
    common: u64,
    regs: Resources,
    message: Message,
    va: u64,
    bytes: u64,
}
impl crate::resident::block_irq::Route for Plan {
    const ID_NAME: &'static str = "apic";
    fn available(_: &BootInfo<'_>, cpu: Cpu) -> bool {
        let hw = crate::hardware::inventory();
        hw.cmos
            && hw.pm1a_port == Q35_PM1A
            && cpu.hwid < 255
            && hw.block_msix.is_some_and(|x| {
                x.bdf <= 255
                    && hw.devices[0]
                        .is_some_and(|d| d.id == 2 && d.transport == PCI && d.bdf == x.bdf)
            })
    }
    fn bind(
        boot: &BootInfo<'_>,
        tables: &mut Tables,
        cpu: Cpu,
        _forward: bool,
    ) -> Result<Self> {
        if !Self::available(boot, cpu) {
            return Err("no authorized Q35 block MSI-X");
        }
        let hw = crate::hardware::inventory();
        let disk = hw.devices[0].ok_or("block device")?;
        let regs = Resources::from(hw.block_msix.ok_or("block MSI-X")?);
        regs.verify(boot, &disk, 2)?;
        let mut ids = [0; MAX_CPUS];
        for (i, c) in ids.iter_mut().zip(boot.cpus()) {
            *i = c.hwid;
        }
        let message = Message::physical_cpu(&ids[..boot.cpu_count() as usize], cpu.hwid, VECTOR)?;
        let common = disk.regions[0];
        if common.bytes < 30 || common.va % 4 != 0 {
            return Err("invalid common configuration");
        }
        for r in [regs.config, regs.table, regs.pending] {
            for page in ((r.va & !(PAGE - 1))..r.va + r.bytes).step_by(PAGE as usize) {
                if tables
                    .lookup(tables.root, page)
                    .map_err(|_| "MSI-X walk")?
                    .0
                    != 0
                {
                    return Err("MSI-X exposed in resident root");
                }
            }
        }
        let begin = tables.bytes_used();
        let controller = tables.allocate()?;
        let va = tables.page_va(controller)?;
        let mapped = (|| {
            for r in boot.memory().filter(|r| {
                r.kind == IMAGE
                    || (r.kind == MMIO
                        && (r.va == machine::APIC
                            || [common, regs.config, regs.table, regs.pending]
                                .iter()
                                .any(|v| r.va <= v.va && v.va < r.va + r.bytes)))
            }) {
                tables.map(controller, r.va, r.pa, r.bytes, r.flags, r.attr)?;
            }
            Ok(())
        })();
        let bytes = tables.bytes_used() - begin;
        if let Err(e) = mapped {
            erase(va, bytes);
            return Err(e);
        }
        detail(format_args!(
            "GLENDA:MSIX_LANE cpu={} apic={} bdf={:#x} vector={VECTOR} private={bytes}",
            cpu.index, cpu.hwid, disk.bdf
        ));
        Ok(Self {
            resident: tables.root,
            controller,
            index: cpu.index as usize,
            id: cpu.hwid,
            hz: boot.clock_hz(),
            common: common.va,
            regs,
            message,
            va,
            bytes,
        })
    }
    fn hardware_id(&self) -> u64 {
        self.id
    }
    fn owns_cpu(&self) -> bool {
        let flags: u64;
        // SAFETY: CPL0, read IF without changing it.
        unsafe { asm!("pushfq","pop {}",out(reg)flags) }
        flags & 512 == 0
            && machine::root() == self.resident
            && machine::ipi_index() == self.index
            && machine::block_destination() == self.id
    }
    fn transfer(&self, op: u64, offset: u64, key: u64) -> Result<(i64, u64, u64)> {
        if !self.owns_cpu() {
            return Err("block APIC owner");
        }
        machine::retire_boot_irq()?;
        let deadline = machine::ticks()
            .checked_add(self.hz.checked_mul(15).ok_or("IO clock")?)
            .ok_or("IO deadline")?;
        machine::activate(self.controller, 0);
        if !line::quiet() {
            fail("block APIC busy");
        }
        let route = crate::hardware::msix::bind(self.common, &self.regs, self.message)
            .unwrap_or_else(|e| fail(e));
        machine::activate(self.resident, 0);
        let mut status = crate::resident::irq_transfer(op, offset, 0x5342_0000_0000_0000 | key);
        machine::activate(self.controller, 0);
        if status >= 0 {
            fail("unconfirmed IO submit")
        }
        let (mut vectors, mut waits) = (0, 0);
        while status == -115 {
            waits += line::wait(deadline).unwrap_or_else(|e| fail(e));
            vectors += 1;
            machine::activate(self.resident, 0);
            status = crate::resident::irq_transfer(op, offset, 0x4342_0000_0000_0000 | key);
            machine::activate(self.controller, 0);
        }
        route
            .drain(self.common, &self.regs)
            .unwrap_or_else(|e| fail(e));
        if !line::quiet() {
            fail("block APIC retirement");
        }
        machine::activate(self.resident, 0);
        Ok((status, vectors, waits))
    }
    fn erase(&self) -> u64 {
        erase(self.va, self.bytes);
        self.bytes
    }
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
