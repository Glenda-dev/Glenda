//! The serialized storage lease temporarily owns PCI queue zero and one
//! EXTIOI target. Only the private controller root maps MSI-X.
use crate::{
    hardware::msix::Resources,
    machine,
    paging::{PAGE, Tables},
    platform::{detail, fail},
};

use glenda_boot_options::hardware::PCI;
use glenda_core::boot::{BootInfo, Cpu, IMAGE, MMIO};
use glenda_interrupt::msix::Message;
type Result<T> = core::result::Result<T, &'static str>;
#[path = "block_irq/io.rs"]
mod io;
use glenda_interrupt::extioi::Source;
use io::Io;
pub(crate) struct Plan {
    resident: u64,
    id: u64,
    lane: Option<Lane>,
}
struct Lane {
    controller: u64,
    source: Source,
    low: u64,
    hz: u64,
    common: u64,
    regs: Resources,
    message: Message,
    va: u64,
    bytes: u64,
}
impl crate::resident::block_irq::Route for Plan {
    const ID_NAME: &'static str = "cpuid";
    fn available(_: &BootInfo<'_>, cpu: Cpu) -> bool {
        let hw = crate::hardware::inventory();
        hw.pch
            .is_some_and(|p| Source::select(&Io, p.first, p.count, p.cascade, cpu.hwid).is_ok())
            && hw.block_msix.is_some_and(|x| {
                x.bdf <= 255
                    && hw.devices[0]
                        .is_some_and(|d| d.id == 2 && d.transport == PCI && d.bdf == x.bdf)
            })
            && io::supported()
    }
    fn bind(boot: &BootInfo<'_>, tables: &mut Tables, cpu: Cpu) -> Result<Self> {
        if cpu.hwid >= 4 && cpu.flags == 2 {
            let mut remote = false;
            for option in crate::platform::options().text.split_ascii_whitespace() {
                if option.starts_with("glenda.cpu.cycle=") {
                    return Err("CPU cycle with restricted EXTIOI");
                }
                remote |= matches!(
                    option,
                    "glenda.blk.runtime=worker" | "glenda.blk.runtime=async"
                );
            }
            if remote {
                detail(format_args!(
                    "GLENDA:EXTIOI_FORWARD cpu={} cpuid={}",
                    cpu.index, cpu.hwid
                ));
                return Ok(Self {
                    resident: tables.root,
                    id: cpu.hwid,
                    lane: None,
                });
            }
        }
        if !Self::available(boot, cpu) {
            return Err("no authorized EXTIOI block MSI-X");
        }
        let hw = crate::hardware::inventory();
        let disk = hw.devices[0].ok_or("block device")?;
        let regs = Resources::from(hw.block_msix.ok_or("block MSI-X")?);
        regs.verify(boot, &disk, 2)?;
        let pch = hw.pch.ok_or("missing PCH")?;
        let source = Source::select(&Io, pch.first, pch.count, pch.cascade, cpu.hwid)?;
        let message = Message {
            address: pch.address,
            data: u32::from(source.vector),
        };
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
        let low = tables.allocate()?;
        let mapped = (|| {
            for r in boot.memory().filter(|r| {
                r.kind == IMAGE
                    || (r.kind == MMIO
                        && (r.va == crate::platform::UART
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
            "GLENDA:EXTIOI_LANE cpu={} cpuid={} bdf={:#x} vector={} cascade={} private={bytes}",
            cpu.index, cpu.hwid, disk.bdf, source.vector, source.cascade
        ));
        Ok(Self {
            resident: tables.root,
            id: cpu.hwid,
            lane: Some(Lane {
                controller,
                source,
                low,
                hz: boot.clock_hz(),
                common: common.va,
                regs,
                message,
                va,
                bytes,
            }),
        })
    }
    fn receives(&self) -> bool {
        self.lane.is_some()
    }
    fn hardware_id(&self) -> u64 {
        self.id
    }
    fn owns_cpu(&self) -> bool {
        machine::csr::<0>() & 7 == 0
            && machine::root() == self.resident
            && machine::csr::<0x20>() & 2047 == self.id
    }
    fn transfer(&self, op: u64, offset: u64, key: u64) -> Result<(i64, u64, u64)> {
        if !self.owns_cpu() || machine::csr::<0x41>() & 1 != 0 {
            return Err("EXTIOI CPU busy");
        }
        let lane = self.lane.as_ref().ok_or("remote EXTIOI required")?;
        let low = machine::csr::<0x19>();
        let deadline = machine::ticks()
            .checked_add(lane.hz.checked_mul(15).ok_or("IO clock")?)
            .ok_or("IO deadline")?;
        machine::activate(lane.controller, lane.low);
        let owned = io::enable().unwrap_or_else(|e| fail(e));
        let ext = lane.source.bind(&Io).unwrap_or_else(|e| fail(e));
        io::quiet(lane.source).unwrap_or_else(|e| fail(e));
        let route = crate::hardware::msix::bind(lane.common, &lane.regs, lane.message)
            .unwrap_or_else(|e| fail(e));
        machine::activate(self.resident, low);
        let mut status = crate::resident::irq_transfer(op, offset, 0x5342_0000_0000_0000 | key);
        machine::activate(lane.controller, lane.low);
        if status >= 0 {
            fail("unconfirmed IO submit")
        }
        let (mut vectors, mut waits) = (0, 0);
        while status == -115 {
            waits += io::wait(lane.source, deadline).unwrap_or_else(|e| fail(e));
            vectors += 1;
            machine::activate(self.resident, low);
            status = crate::resident::irq_transfer(op, offset, 0x4342_0000_0000_0000 | key);
            machine::activate(lane.controller, lane.low);
        }
        route
            .drain(lane.common, &lane.regs)
            .unwrap_or_else(|e| fail(e));
        ext.drain(&Io).unwrap_or_else(|e| fail(e));
        io::restore(owned).unwrap_or_else(|e| fail(e));
        io::quiet(lane.source).unwrap_or_else(|e| fail(e));
        machine::activate(self.resident, low);
        Ok((status, vectors, waits))
    }
    fn erase(&self) -> u64 {
        if let Some(lane) = &self.lane {
            erase(lane.va, lane.bytes);
            lane.bytes
        } else {
            0
        }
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
