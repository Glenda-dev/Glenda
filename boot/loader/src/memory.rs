//! GBI1 producer. Build the fixed tables in their final allocation, then
//! merge the successful ExitBootServices map without using the firmware heap.

use crate::image::Image;
use crate::index::{INDEX_FILE, MAX_ITEMS};
#[cfg(target_arch = "loongarch64")]
use crate::la_efi as r_efi;
use crate::platform::{Isa, Platform};
use crate::{FIRST_PC, IMAGE, PAGE, Result, UART, WORKSPACE, pages};
use bytemuck::{Pod, Zeroable};
use core::mem::{offset_of, size_of};
use r_efi::efi;

pub const READ: u32 = 1;
pub const WRITE: u32 = 2;
pub const EXECUTE: u32 = 4;
const RW: u32 = READ | WRITE;
const FREE: u16 = 1;
const CORE_IMAGE: u16 = 2;
const BOOT_DATA: u16 = 3;
const BOOT_TABLES: u16 = 4;
const BOOTSTRAP: u16 = 5;
const CORE_POOL: u16 = 6;
pub const MODULE: u16 = 7;
pub const MODULE_FLAGS: u32 = READ | (1 << 5);
pub const MMIO: u16 = 8;
const RESERVED: u16 = 9;
pub const DEFERRED:u16=10;

pub const INFO_BYTES: usize = 1 << 20;
pub const TABLE_BYTES: usize = 4 << 20;
const POOL_BYTES: u64 = 16 << 20;
const STACK_BYTES: u64 = 128 << 10;
const LOCAL_BYTES: u64 = 256 << 10;
const CPU_STRIDE: u64 = STACK_BYTES + LOCAL_BYTES;
const MAX_RANGES: usize = 512;
const UNKNOWN_NODE: u32 = u32::MAX;
const MODULE_BASE: u64 = IMAGE + 0x2000_0000;
const MODULE_LIMIT: u64 = IMAGE + 0x5000_0000;

#[derive(Copy, Clone, Pod, Zeroable)]
#[repr(C)]
pub struct Header {
    magic: [u8; 4],
    major: u16,
    minor: u16,
    pub total: u32,
    header: u16,
    machine: u16,
    require: u64,
    available: u64,
    self_pa: u64,
    pub self_va: u64,
    pub entry_va: u64,
    pub boot_cpu: u64,
    image_pa: u64,
    image_va: u64,
    image_bytes: u64,
    pub root_pa: u64,
    platform_pa: u64,
    platform_bytes: u64,
    clock_hz: u64,
    boot_nonce: u64,
    mem_off: u32,
    mem_count: u32,
    cpu_off: u32,
    cpu_count: u32,
    mod_off: u32,
    mod_count: u32,
    seed_off: u32,
    seed_len: u32,
    platform: u32,
    page_shift: u8,
    va_bits: u8,
    pa_bits: u8,
    mode: u8,
    first_pc: u64,
    first_sp: u64,
    first_tx: u64,
    first_rx: u64,
    first_budget_ns: u64,
    first_period_ns: u64,
    first_order: u32,
    clock_id: u32,
    first_stack_bytes: u64,
    reserved: [u64; 3],
}

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub struct Region {
    pub pa: u64,
    pub va: u64,
    pub bytes: u64,
    pub kind: u16,
    attr: u16,
    pub flags: u32,
    node: u32,
    resource: u32,
    reserved: u64,
}

impl Region {
    pub fn new(pa: u64, va: u64, bytes: u64, kind: u16, flags: u32) -> Self {
        Self {
            pa,
            va,
            bytes,
            kind,
            flags,
            attr: match (kind, va) {
                (MMIO, _) => 2,
                (RESERVED, 0) => 3,
                _ => 0,
            },
            node: UNKNOWN_NODE,
            resource: 0,
            reserved: 0,
        }
    }
}

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct Cpu {
    hwid: u64,
    index: u32,
    flags: u32,
    node: u32,
    reserved0: u32,
    stack_top: u64,
    stack_bytes: u64,
    local_va: u64,
    local_bytes: u64,
    reserved1: u64,
}

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct BootModule {
    id: u32,
    kind: u16,
    flags: u16,
    pa: u64,
    bytes: u64,
    name_off: u32,
    name_len: u16,
    reserved0: u16,
    reserved: [u64; 2],
}

const RANGE_BYTES: usize = MAX_RANGES * size_of::<Region>();
const MODULE_BYTES: usize = MAX_ITEMS * size_of::<BootModule>();

const _: () = {
    assert!(size_of::<Header>() == 256 && size_of::<Cpu>() == 64 && size_of::<Region>() == 48);
    assert!(offset_of!(Header, mem_off) == 128 && offset_of!(Header, first_pc) == 168);
    assert!(offset_of!(Header, first_stack_bytes) == 224);
    assert!(size_of::<BootModule>() == 48 && offset_of!(BootModule, name_off) == 24);
    assert!(
        256 + 256 * 64 + RANGE_BYTES + MODULE_BYTES + MAX_ITEMS * 256
            <= INFO_BYTES - glenda_boot_options::PAGE
    );
};

pub struct Layout {
    cpu_area: u64,
    first_stack: u64,
    pub dtb_offset: u64,
    pub bytes: u64,
}

impl Layout {
    pub fn new(platform: &Platform, dtb_bytes: u64) -> Result<Self> {
        let cpu_area = (INFO_BYTES + TABLE_BYTES) as u64 + POOL_BYTES;
        let first_stack = cpu_area + CPU_STRIDE * platform.cpus.len() as u64;
        let dtb_offset = first_stack + STACK_BYTES + PAGE * 2;
        let bytes = dtb_offset
            .checked_add(pages(dtb_bytes)?)
            .ok_or("workspace overflow")?;
        if bytes > MODULE_BASE - WORKSPACE || dtb_bytes == 0 || platform.cpus.is_empty() {
            return Err("invalid handoff workspace size");
        }
        Ok(Self {
            cpu_area,
            first_stack,
            dtb_offset,
            bytes,
        })
    }

    pub fn boot_stack_top(&self) -> u64 {
        WORKSPACE + self.cpu_area + STACK_BYTES
    }
}

pub struct Record<'a> {
    pub header: &'a mut Header,
    ranges: &'a mut [Region],
    count: usize,
    modules: &'a mut [BootModule],
    names: &'a mut [u8],
    names_used: usize,
    options: &'a mut [u8],
    next_va: u64,
}

impl<'a> Record<'a> {
    /// Reserve a trailer outside the GBI1 record. It shares the validated,
    /// read-only BootData mapping but never overlaps any embedded table.
    pub fn command_line(&mut self, bytes: &[u8]) -> Result<()> {
        glenda_boot_options::encode(bytes, self.options)
    }

    /// Optional ABI 1 §19. Older cores can leave it out of the intersection.
    pub fn offer_native_call(&mut self) {
        self.header.available |= 1 << 8;
    }

    /// The selected trusted service requires a distinct read-only segment.
    pub fn require_trusted_ro(&mut self) {
        self.header.available |= 1 << 10;
        self.header.require |= 1 << 10;
    }

    /// Called only after retaining the AArch64 VHE host. The kernel probes
    /// stage 2, ICH and timer capacity before accepting these requirements.
    pub fn require_vm1(&mut self) -> Result<()> {
        if self.header.machine != 183 {
            return Err("VM1 requires AArch64");
        }
        self.header.available |= 0x1808;
        self.header.require |= 0x808;
        Ok(())
    }

    /// The workspace starts at the physical address of the BootData buffer.
    pub fn new(
        info: &'a mut [u8],
        layout: &Layout,
        platform: &Platform,
        image: &Image<'_>,
        image_pa: u64,
        dtb_bytes: u64,
        trampoline: u64,
    ) -> Result<Self> {
        let base = info.as_ptr() as u64;
        if info.len() != INFO_BYTES || !base.is_multiple_of(PAGE) {
            return Err("invalid BootData buffer");
        }
        // The final UEFI descriptor count is unknown until boot services
        // exit. Reserve fixed capacities so no in-place moves are necessary.
        info.fill(0);
        let (info, options) = info.split_at_mut(INFO_BYTES - glenda_boot_options::PAGE);
        let (header, tail) = info.split_at_mut(size_of::<Header>());
        let (cpus, tail) = tail.split_at_mut(size_of::<Cpu>() * platform.cpus.len());
        let (ranges, tail) = tail.split_at_mut(RANGE_BYTES);
        let (modules, names) = tail.split_at_mut(MODULE_BYTES);
        let header = bytemuck::from_bytes_mut::<Header>(header);
        let cpus = bytemuck::cast_slice_mut::<u8, Cpu>(cpus);
        let ranges = bytemuck::cast_slice_mut::<u8, Region>(ranges);
        let tx = WORKSPACE + layout.first_stack + STACK_BYTES;
        *header = Header {
            magic: *b"GBI1",
            major: 1,
            header: 256,
            machine: platform.isa.machine(),
            available: u64::from(cpus.len() > 1),
            self_pa: base,
            self_va: WORKSPACE,
            entry_va: image.entry,
            boot_cpu: platform.cpus[0],
            image_pa,
            image_va: IMAGE,
            image_bytes: image.size,
            root_pa: base + INFO_BYTES as u64,
            platform_pa: base + layout.dtb_offset,
            platform_bytes: dtb_bytes,
            clock_hz: platform.clock_hz,
            boot_nonce: platform.nonce,
            mem_off: 256 + cpus.len() as u32 * 64,
            cpu_off: 256,
            cpu_count: cpus.len() as u32,
            platform: if matches!(platform.isa, Isa::X86_64 | Isa::Loongarch64) {
                1
            } else {
                2
            },
            page_shift: 12,
            va_bits: platform.isa.va_bits(),
            pa_bits: platform.pa_bits,
            mode: 1,
            first_pc: FIRST_PC,
            first_sp: tx,
            first_tx: tx,
            first_rx: tx + PAGE,
            first_budget_ns: 1_000_000,
            first_period_ns: 10_000_000,
            first_order: 4,
            clock_id: match platform.isa {
                Isa::X86_64 => 1,
                Isa::Riscv64 => 3,
                Isa::Loongarch64 => 4,
                Isa::Arm64 => 2,
            },
            first_stack_bytes: STACK_BYTES,
            ..Header::zeroed()
        };
        for (i, cpu) in cpus.iter_mut().enumerate() {
            let stack_top = layout.boot_stack_top() + CPU_STRIDE * i as u64;
            *cpu = Cpu {
                hwid: platform.cpus[i],
                index: i as u32,
                flags: if i == 0 { 3 } else { 2 },
                node: UNKNOWN_NODE,
                stack_top,
                stack_bytes: STACK_BYTES,
                local_va: stack_top,
                local_bytes: LOCAL_BYTES,
                ..Cpu::zeroed()
            };
        }

        let mut record = Record {
            header,
            ranges,
            count: 0,
            modules: bytemuck::cast_slice_mut(modules),
            names,
            names_used: 0,
            options,
            next_va: MODULE_BASE,
        };
        let mut end = 0;
        for seg in &image.segments {
            if seg.offset > end {
                record.add(Region::new(
                    image_pa + end,
                    IMAGE + end,
                    seg.offset - end,
                    CORE_IMAGE,
                    READ,
                ))?;
            }
            record.add(Region::new(
                image_pa + seg.offset,
                IMAGE + seg.offset,
                seg.size,
                CORE_IMAGE,
                seg.permissions,
            ))?;
            end = seg.offset + seg.size;
        }
        let mut workspace = |offset, size, kind, flags| {
            record.add(Region::new(
                base + offset,
                WORKSPACE + offset,
                size,
                kind,
                flags,
            ))
        };
        workspace(0, INFO_BYTES as u64, BOOT_DATA, READ)?;
        workspace(INFO_BYTES as u64, TABLE_BYTES as u64, BOOT_TABLES, RW)?;
        workspace((INFO_BYTES + TABLE_BYTES) as u64, POOL_BYTES, CORE_POOL, RW)?;
        workspace(
            layout.cpu_area,
            layout.first_stack - layout.cpu_area,
            BOOTSTRAP,
            RW,
        )?;
        workspace(layout.first_stack, STACK_BYTES, BOOTSTRAP, RW)?;
        workspace(layout.first_stack + STACK_BYTES, PAGE, BOOTSTRAP, RW)?;
        workspace(
            layout.first_stack + STACK_BYTES + PAGE,
            PAGE,
            BOOTSTRAP,
            READ,
        )?;
        workspace(layout.dtb_offset, pages(dtb_bytes)?, RESERVED, READ)?;
        if matches!(platform.isa, Isa::X86_64 | Isa::Loongarch64) {
            if let Some(pa) = platform.local_apic {
                record.add(Region::new(pa, IMAGE + 0x61c2_0000, PAGE, MMIO, RW))?;
            }
            // Q35 modern VirtIO capabilities occupy four device pages per BAR.
            // The Q35 PCI aperture is never included in the RAM grant.
            for (index, pa) in platform.pci.iter().enumerate() {
                if let Some(base) = pa {
                    record.add(Region::new(
                        *base,
                        IMAGE + 0x61c0_0000 + (index as u64) * 0x10000,
                        4 * PAGE,
                        MMIO,
                        RW,
                    ))?;
                }
            }
        }
        if platform.isa != Isa::X86_64 {
            if platform.isa == Isa::Loongarch64 {
                record.add(Region::new(
                    0x100d0000,
                    IMAGE + 0x61a0_0000,
                    PAGE,
                    MMIO,
                    READ,
                ))?;
                record.add(Region::new(0x100e0000, IMAGE + 0x71f00000, PAGE, MMIO, RW))?;
            }
            record.add(Region::new(
                platform.isa.uart() & !(PAGE - 1),
                UART,
                PAGE,
                MMIO,
                RW,
            ))?;
        }
        if let Some(pa) = platform.diagnostic_mmio {
            // Private QEMU transports. Exclude from
            // the general boot grant directory and from user mappings.
            record.add(Region::new(pa, IMAGE + 0x6100_0000, PAGE, MMIO, RW))?;
            if let Some(rtc) = platform.resident_rtc {
                // Arm uses a 512-byte stride within the same physical page.
                // RISC-V provides a separate 4 KiB page for each device.
                if platform.isa == Isa::Riscv64 {
                    record.add(Region::new(pa + PAGE, IMAGE + 0x6180_0000, PAGE, MMIO, RW))?;
                    record.add(Region::new(
                        pa + 2 * PAGE,
                        IMAGE + 0x6190_0000,
                        PAGE,
                        MMIO,
                        RW,
                    ))?;
                }
                record.add(Region::new(rtc, IMAGE + 0x61a0_0000, PAGE, MMIO, READ))?;
            }
        }
        if let Some(gic) = &platform.gic {
            // The distributor and per-CPU redistributors are private to the
            // interrupt controller HAL. Never set the boot delivery bit.
            record.add(Region::new(
                gic.distributor,
                IMAGE + 0x7200_0000,
                64 << 10,
                MMIO,
                RW,
            ))?;
            let mut va = IMAGE + 0x7300_0000;
            for &(pa, bytes) in &gic.redistributors {
                record.add(Region::new(pa, va, bytes, MMIO, RW))?;
                va += bytes;
            }
        }
        record.add(Region::new(
            trampoline,
            trampoline,
            2 * PAGE,
            RESERVED,
            READ | EXECUTE,
        ))?;
        record.sort_and_check()?;
        Ok(record)
    }

    pub fn remaining_module_bytes(&self) -> u64 {
        MODULE_LIMIT - self.next_va
    }

    /// Reserve the two pages allocated by UEFI for the AMD64 SIPI entry
    /// and its low CR3. The BSP cannot reach this alias after handoff.
    pub fn ap_startup(&mut self, pa: u64) -> Result<()> {
        const ALIAS: u64 = 0xffff_ffff_e1c3_0000;
        if self.header.machine != Isa::X86_64.machine()
            || self.header.cpu_count < 2
            || !(PAGE..=0x9e000).contains(&pa)
            || !pa.is_multiple_of(PAGE)
            || self.mappings().iter().any(|r| r.va == ALIAS)
        {
            return Err("invalid SIPI allocation");
        }
        self.add(Region::new(pa, ALIAS, 2 * PAGE, BOOT_TABLES, RW))?;
        self.sort_and_check()
    }

    /// Publish a page-isolated file. The exact length excludes the zeroed
    /// tail of the final page. Execution rights are never transferred here.
    pub fn attach_approval(&mut self,data:&[u8])->Result<()> {
        if !matches!((self.header.mod_count,data.len()),(1|3,64)|(5,96)){return Err("approval shape");}
        let id=self.header.mod_count+1;
        self.attach(id,glenda_module::assembly::minimal::APPROVAL_FILE,data)?;
        self.modules[(id-1) as usize].kind=2;
        Ok(())
    }

    pub fn attach_root(&mut self, data:&[u8])->Result<()> {
        let id=self.header.mod_count+1;
        self.attach(id,"root.cpio",data)?;
        self.modules[(id-1) as usize].kind=2;
        Ok(())
    }

    pub fn attach(&mut self, id: u32, name: &str, data: &[u8]) -> Result<()> {
        let index = self.header.mod_count as usize;
        let pa = data.as_ptr() as u64;
        let bytes = data.len() as u64;
        let span = pages(bytes)?;
        if index >= MAX_ITEMS
            || id != self.header.mod_count + 1
            || (id == 1) != (name == INDEX_FILE)
            || !(1..=255).contains(&name.len())
            || name.as_bytes().contains(&0)
            || !pa.is_multiple_of(PAGE)
            || bytes == 0
            || span > self.remaining_module_bytes()
        {
            return Err("invalid boot module allocation");
        }
        let mut region = Region::new(pa, self.next_va, span, MODULE, MODULE_FLAGS);
        region.resource = id;
        self.add(region)?;
        self.sort_and_check()?;

        self.header.mod_off = self.header.mem_off + RANGE_BYTES as u32;
        let names_off = self.header.mod_off + MODULE_BYTES as u32;
        let end = self.names_used + name.len();
        self.names[self.names_used..end].copy_from_slice(name.as_bytes());
        self.modules[index] = BootModule {
            id,
            kind: if id == 1 { 2 } else { 1 },
            flags: 1,
            pa,
            bytes,
            name_off: names_off + self.names_used as u32,
            name_len: name.len() as u16,
            ..BootModule::zeroed()
        };
        self.names_used = end.next_multiple_of(8);
        self.header.mod_count += 1;
        self.header.total = names_off + self.names_used as u32;
        self.next_va += span;
        Ok(())
    }

    fn add(&mut self, range: Region) -> Result<()> {
        *self
            .ranges
            .get_mut(self.count)
            .ok_or("GBI1 memory table full")? = range;
        self.count += 1;
        Ok(())
    }

    fn sort_and_check(&mut self) -> Result<()> {
        let ranges = &mut self.ranges[..self.count];
        ranges.sort_unstable_by_key(|r| r.pa);
        let mut previous = 0;
        for range in ranges {
            previous = range
                .pa
                .checked_add(range.bytes)
                .filter(|&end| {
                    range.bytes > 0 && range.pa >= previous && end <= 1u64 << self.header.pa_bits
                })
                .ok_or("invalid or overlapping physical memory ranges")?;
        }
        Ok(())
    }

    pub fn mappings(&self) -> &[Region] {
        &self.ranges[..self.count]
    }

    /// Overlay explicit kernel allocations on the final firmware map. Firmware
    /// can coalesce adjacent allocations, so matching descriptor starts is
    /// insufficient. Keep boot-service memory reserved during the handoff.
    pub fn finish(
        &mut self,
        descriptors: impl Iterator<Item = efi::MemoryDescriptor>,
    ) -> Result<()> {
        let explicit = self.count;
        for desc in descriptors {
            let mut cursor = desc.physical_start;
            let end = desc
                .number_of_pages
                .checked_mul(PAGE)
                .and_then(|bytes| cursor.checked_add(bytes))
                .ok_or("EFI memory overflow")?;
            if cursor >= end || !cursor.is_multiple_of(PAGE) {
                return Err("invalid EFI range");
            }
            let free = desc.r#type == efi::CONVENTIONAL_MEMORY
                && desc.attribute
                    & (efi::MEMORY_WB | efi::MEMORY_RUNTIME | efi::MEMORY_NV | efi::MEMORY_SP)
                    == efi::MEMORY_WB;
            let kind = if free { FREE } else { RESERVED };
            for i in 0..explicit {
                let known = self.ranges[i];
                if cursor >= end || known.pa >= end {
                    break;
                }
                if known.kind==DEFERRED && free && cursor<known.pa+known.bytes {
                    return Err("external PCI range aliases RAM");
                }
                if known.pa > cursor {
                    self.add(Region::new(cursor, 0, known.pa - cursor, kind, 0))?;
                }
                cursor = cursor.max(known.pa + known.bytes);
            }
            if cursor < end {
                self.add(Region::new(cursor, 0, end - cursor, kind, 0))?;
            }
        }
        self.sort_and_check()?;
        self.header.mem_count = self.count as u32;
        self.header.total = self
            .header
            .total
            .max(self.header.mem_off + self.header.mem_count * 48);
        Ok(())
    }
}

/// QEMU ivshmem-plain (revision 1, RAM class) exposes a non-MSI-X,
/// prefetchable 64-bit data BAR. No device registers are handed off.
pub fn ivshmem(c:&[u8;64],desc:&[u8;46],bytes:u64)->Result<u64>{
    use glenda_module::assembly::fabric::{APP,NIC};
    let word=|i:usize|u64::from_le_bytes(desc[i..i+8].try_into().unwrap());
    if c[..4]!=[0xf4,0x1a,0x10,0x11] || c[8..12]!=[1,0,0,5] || c[14]!=0 || c[20..24]!=[0;4] || c[24]&15!=12{
        return Err("ivshmem-plain identity");
    }
    let bar=u64::from_le_bytes(c[24..32].try_into().unwrap())&!15;
    if !matches!(bytes,APP|NIC) || desc[..4]!=[0x8a,43,0,0] || word(38)!=bytes || word(6)!=64{
        return Err("ivshmem-plain length");
    }
    let pa=word(14);
    if pa==0 || !pa.is_multiple_of(bytes) || pa.checked_add(bytes).is_none() || pa.wrapping_add(word(30))!=bar {
        return Err("ivshmem-plain PCI translation");
    }
    Ok(pa)
}

impl Record<'_>{
    pub fn require_shared(&mut self){
        self.header.available|=1<<9;
        self.header.require|=1<<9;
    }
    pub fn defer(&mut self,pa:u64,d:glenda_module::assembly::fabric::Device)->Result<()>{
        let mut r=Region::new(pa,0,d.bytes,DEFERRED,0);
        r.resource=d.slot.try_into().map_err(|_|"fabric resource")?;
        self.add(r)?;
        self.sort_and_check()
    }
}
