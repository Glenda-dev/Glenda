//! A reserved, initially non-present 4 KiB leaf shared by the CPU fault
//! path and device attachment. Its backing is already part of the private
//! RAM grant. The loader has zeroed / populated RAM before withdrawing its
//! direct map, so publishing a PTE must never zero an installed Image.
use super::*;
use glenda_core::hypervisor::{Leaf, State};

pub const GPA: u64 = 0x4600_1000;
const TABLE: usize = 1024;
const ENTRY: usize = TABLE + 1;
const STATE: usize = 1536;

#[repr(C)]
#[derive(Default)]
struct Record {
    oid: u64,
    next: u64,
    pending: u64,
    installed: u64,
    creates: u64,
    joins: u64,
}
#[derive(Clone, Copy)]
pub struct Fill {
    oid: u64,
    id: u64,
}
impl Config {
    pub(super) fn lazy(self) -> bool {
        self.arg1 == 0 && self.ram_gpa == 0x4000_0000 && self.ram_bytes == 0x2000_0000
    }
    pub(super) fn split(self, table: &mut [u64; 2048]) {
        let start = GPA - 4096;
        let pa = self.ram_pa + start - self.ram_gpa;
        for i in 0..512 {
            table[TABLE + i] = (pa + i as u64 * 4096) | 0x7ff;
        }
        table[ENTRY] = 0;
        table[512 + ((start >> 21) & 511) as usize] = (self.tables_pa + 8192) | 3;
    }
    fn record(self) -> *mut Record {
        (super::super::DIRECT + self.tables_pa + 8 * STATE as u64) as *mut Record
    }
    fn entry(self) -> *mut u64 {
        (super::super::DIRECT + self.tables_pa + 8 * ENTRY as u64) as *mut u64
    }
    pub(super) unsafe fn initialize(self, oid: u64) {
        if self.lazy() {
            // SAFETY: this is the private fourth metadata page. KHI uses
            // that page as a table and is excluded by lazy().
            unsafe {
                self.record().write(Record {
                    oid,
                    next: 1 << 40,
                    ..Default::default()
                })
            };
        }
    }
    pub(super) unsafe fn dynamic_id(self, oid: u64) -> Result<u64> {
        // SAFETY: root held across this table walk.
        let p = unsafe { &*self.record() };
        if p.oid != oid || p.installed == 0 {
            return Err("VM1 stale leaf");
        }
        Ok(p.installed)
    }
    pub(super) unsafe fn demand_counts(self) -> (u64, u64) {
        if !self.lazy() {
            return (0, 0);
        }
        // SAFETY: called by the last owner before scrubbing the root.
        let p = unsafe { &*self.record() };
        (p.creates, p.joins)
    }

    /// # Safety
    /// The sole root owner holds this exact Config and all its pinned
    /// pages through publication. No VCPU occupies hardware during a call.
    pub unsafe fn request(self, vm: &mut Vm) -> Result<Fill> {
        if !self.lazy() {
            return Err("VM1 unsupported demand mapping");
        }
        let info = vm.info();
        // SAFETY: unique owner serializes monitor and EL2 operations.
        let p = unsafe { &mut *self.record() };
        if p.oid != info[0] || info[1] != State::Running as u64 {
            return Err("VM1 stale fault");
        }
        let id = if p.installed != 0 {
            p.installed
        } else if p.pending != 0 {
            p.joins += 1;
            p.pending
        } else {
            p.next = p.next.checked_add(1).ok_or("VM1 mapID exhausted")?;
            p.pending = p.next;
            p.pending
        };
        Ok(Fill { oid: p.oid, id })
    }

    /// # Safety
    /// Same root pin as request. The opaque fill cannot name any other
    /// physical page and a late completion cannot resurrect a prior leaf.
    pub unsafe fn publish(self, vm: &mut Vm, fill: Fill) -> Result<u64> {
        if !self.lazy() {
            return Err("VM1 unexpected demand completion");
        }
        let info = vm.info();
        // SAFETY: identical unique ownership as request.
        let p = unsafe { &mut *self.record() };
        if p.oid != fill.oid || p.oid != info[0] || info[1] != State::Running as u64 {
            return Err("VM1 stale fill");
        }
        if p.installed == fill.id {
            return Ok(fill.id);
        }
        if p.installed != 0 || p.pending != fill.id {
            return Err("VM1 replaced fill");
        }
        vm.check_leaf(Leaf {
            vm: fill.oid,
            map_id: fill.id,
            base: GPA,
            bytes: 4096,
            rights: 224,
            private: true,
            ordinary: true,
            invalidating: false,
        })
        .map_err(|_| "VM1 fault authorization")?;
        vm.publish_version(info[3].checked_add(1).ok_or("VM1 version exhausted")?)
            .map_err(|_| "VM1 fault generation")?;
        let pa = self.ram_pa + GPA - self.ram_gpa;
        // SAFETY: this reserved leaf is absent, non-aliased, and its
        // private backing cannot be exposed to the monitor.
        unsafe { self.entry().write_volatile(pa | 0x7ff) };
        hardware::invalidate();
        p.pending = 0;
        p.installed = fill.id;
        p.creates += 1;
        Ok(fill.id)
    }

    /// # Safety
    /// Hold the live root while preparing the authorized device range.
    pub unsafe fn populate(self, vm: &mut Vm, start: u64, end: u64) -> Result<()> {
        if start >= end || start < self.ram_gpa || end > self.ram_gpa + self.ram_bytes {
            return Err("VM1 invalid range");
        }
        if self.lazy() && start < GPA + 4096 && GPA < end {
            // SAFETY: called from a synchronous stopped-provider loan.
            unsafe {
                let fill = self.request(vm)?;
                self.publish(vm, fill)?;
            }
        }
        Ok(())
    }

    /// # Safety
    /// The root is paused with its devices fenced. All references to
    /// this generation must be revoked before breaking its mapping.
    #[allow(dead_code)]
    pub unsafe fn withdraw(self, vm: &mut Vm, id: u64) -> Result<()> {
        if !self.lazy() {
            return Err("VM1 no demand grant");
        }
        let info = vm.info();
        // SAFETY: exclusive paused root and stopped device owner.
        let p = unsafe { &mut *self.record() };
        if info[1] != State::Paused as u64 || p.oid != info[0] || id == 0 || p.installed != id {
            return Err("VM1 stale withdrawal");
        }
        vm.publish_version(info[3].checked_add(1).ok_or("VM1 map version")?)
            .map_err(|_| "VM1 withdrawal")?;
        // SAFETY: pinned stage-2 table, followed by synchronous VMID TLBI.
        unsafe { self.entry().write_volatile(0) };
        hardware::invalidate();
        p.installed = 0;
        Ok(())
    }
}
