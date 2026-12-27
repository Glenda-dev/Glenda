//! VM1 on a VHE host. The boot owner reserves the guest frames, root
//! storage, VMID and timer until launch returns with the stage-2 TLB drained.

use core::arch::{asm, global_asm};
use glenda_core::hypervisor::{Backing, Domain, IrqOp, Launch, Trap, Vm};

#[path = "hypervisor/demand.rs"]
pub mod demand;
#[path = "hypervisor/gic.rs"]
mod gic;
#[path = "hypervisor/hardware.rs"]
mod hardware;
#[path = "hypervisor/machine.rs"]
mod machine;
use hardware::Frame;

type Result<T> = core::result::Result<T, &'static str>;

#[derive(Clone, Copy)]
pub struct Config {
    pub ram_pa: u64,
    pub ram_bytes: u64,
    pub ram_gpa: u64,
    pub entry: u64,
    pub arg0: u64,
    pub arg1: u64,
    pub rx_bytes: u64,
    pub tables_pa: u64,
    pub cpu_count: u64,
}
pub use glenda_core::hypervisor::RESERVE_BYTES;
impl Config {
    pub fn backing(self) -> Backing {
        Backing {
            ram: self.ram_pa,
            bytes: self.ram_bytes,
            tables: self.tables_pa,
        }
    }
}

pub fn supported() -> u64 {
    if hardware::Hardware::probe().is_ok() {
        0x1809
    } else {
        0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Shutdown,
    Reset,
}

/// Per-root evidence from the serialized hardware execution path. Counter
/// values are emulator ticks, not physical performance measurements.
#[derive(Default)]
pub struct Report {
    pub root: u64,
    pub host_mask: u64,
    pub ipa_leaves: u64,
    pub demand_creates: u64,
    pub demand_joins: u64,
    pub entries: u64,
    pub bells: u64,
    pub bell_wakes: u64,
    pub lines: u64,
    pub retired_links: u64,
    pub stale_links: u64,
    pub budget_exits: u64,
    pub sample: hardware::IrqSample,
    pub wfi: u64,
    pub wake: u64,
    pub wait_0703: u64,
    pub wait_retired: u64,
    pub sgi: u64,
    pub on: u64,
    pub off: u64,
    pub charged: [u64; 8],
}

pub trait Monitor {
    fn links(&self)->bool {false}
    fn ready_bells(&self)->u64 {0}
    // Pure HAL clients have no language runtime to suspend.
    fn suspend(&mut self, _run: glenda_core::hypervisor::Run) -> Result<()> {
        Ok(())
    }
    fn resume(&mut self, _run: glenda_core::hypervisor::Run, _exit: u64) -> Result<()> {
        Ok(())
    }
    fn quiesce(&mut self, _root: u64) -> Result<()> {
        Ok(())
    }
    fn retired(&mut self, _report: &Report) {}
    fn call(&mut self, words: &mut [u64; 16], owner: &mut Domain) -> Result<()>;
}

impl<F: FnMut(&mut [u64]) -> Result<()>> Monitor for F {
    fn call(&mut self, words: &mut [u64; 16], _owner: &mut Domain) -> Result<()> {
        self(words)?;
        if words[0] != 0 {
            return Err("VM1 provider rejected command");
        }
        Ok(())
    }
}

/// # Safety
/// The caller has exclusive ownership of the current VHE CPU with PPI 26
/// configured and DAIF masked. The two-MiB aligned RAM grant and the
/// RESERVE_BYTES area are disjoint, pinned and coherent. Only the reserved
/// metadata area needs a direct mapping after loading the guest image.
/// The monitor must not retain live Rust references into guest memory.
pub unsafe fn launch(config: Config, monitor: &mut impl Monitor, grant: Launch) -> Result<Stop> {
    if config.backing() != grant.backing() {
        return Err("VM1 backing changed");
    }
    // SAFETY: All ownership requirements are inherited from launch.
    let hardware = unsafe { hardware::Hardware::prepare(config)? };
    const {
        assert!(size_of::<Domain>() + 16384 <= RESERVE_BYTES as usize);
    }
    let record = (super::DIRECT + config.tables_pa + 16384) as *mut Domain;
    // SAFETY: The grant pins a page-aligned, private record after the
    // four table pages, disjoint from RAM and mailbox aliases. The record
    // cannot escape this invocation. Retire translations before erasure.
    unsafe {
        record.write(
            grant
                .create(config.cpu_count, hardware.frequency)
                .map_err(|_| "VM1 object retype")?,
        );
        let result = machine::boot(config, monitor, &hardware, &mut *record);
        drop(hardware);
        record.drop_in_place();
        core::ptr::write_bytes(
            (super::DIRECT + config.tables_pa) as *mut u8,
            0,
            RESERVE_BYTES as usize,
        );
        result
    }
}

impl Config {
    /// Resolve an actual installed leaf, including stage-2 access bits.
    /// Static mappings use their first 4K index plus one. The reserved
    /// demand range has its own monotonically increasing ID.
    ///
    /// # Safety
    /// Only during launch with these exact pinned tables and root.
    pub unsafe fn resolve(
        &self,
        vm: u64,
        gpa: u64,
    ) -> Result<(glenda_core::hypervisor::Leaf, u64)> {
        let offset = gpa
            .checked_sub(self.ram_gpa)
            .filter(|&d| d < self.ram_bytes)
            .ok_or("VM1 GPA")?;
        // SAFETY: The HAL has pinned these four pages for all guest entries.
        let t = unsafe { &*((super::DIRECT + self.tables_pa) as *const [u64; 2048]) };
        if t[(gpa >> 30) as usize] != (self.tables_pa + 4096) | 3 {
            return Err("VM1 stale root");
        }
        let d = t[512 + ((gpa >> 21) & 511) as usize];
        let (entry, bytes) = match d & 3 {
            1 => (d, 1 << 21),
            3 => {
                let start = match d.checked_sub(self.tables_pa) {
                    Some(8195) => 1024,
                    Some(12291) => 1536,
                    _ => return Err("VM1 table outside grant"),
                };
                (t[start + ((gpa >> 12) & 511) as usize], 4096)
            }
            _ => return Err("VM1 absent GPA"),
        };
        let rel = offset & !(bytes - 1);
        let pa = self.ram_pa + rel;
        let xn = 1 << 54;
        let attr = entry & !xn;
        let ty = if bytes == 4096 { 3 } else { 1 };
        if attr != pa | 0x77c | ty && attr != pa | 0x7fc | ty {
            return Err("VM1 frame grant mismatch");
        }
        let rights =
            32 | if entry & 128 != 0 { 64 } else { 0 } | if entry & xn == 0 { 128 } else { 0 };
        Ok((
            glenda_core::hypervisor::Leaf {
                vm,
                map_id: if self.lazy() && self.ram_gpa + rel == demand::GPA {
                    // SAFETY: the current guest root is pinned by the caller.
                    unsafe { self.dynamic_id(vm)? }
                } else {
                    1 + (rel >> 12)
                },
                base: self.ram_gpa + rel,
                bytes,
                rights,
                private: self.arg1 == 0,
                ordinary: true,
                invalidating: false,
            },
            pa,
        ))
    }
}
