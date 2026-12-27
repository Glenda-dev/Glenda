//! Independent, byte-oriented parser for the GBI1 firmware handoff.
//!
//! The caller supplies one private snapshot. Only successfully validated records
//! can be used for memory discovery, CPU bring-up and the initial grant list.

use core::ops::Range;

pub const MAGIC: u64 = 0x3149_4247;
pub const HEADER: usize = 256;
pub const MAX_BYTES: usize = 1 << 20;
pub const MAX_RANGES: usize = 512;
pub const MAX_CPUS: usize = 256;
pub const MAX_MODULES: usize = 128;

pub const FREE: u16 = 1;
pub const IMAGE: u16 = 2;
pub const BOOT_DATA: u16 = 3;
pub const BOOT_TABLES: u16 = 4;
pub const BOOTSTRAP: u16 = 5;
pub const POOL: u16 = 6;
pub const MODULE: u16 = 7;
pub const MMIO: u16 = 8;
pub const RESERVED: u16 = 9;
pub const DEFERRED: u16 = 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Arguments,
    Header,
    Geometry,
    Tables,
    Capacity,
    Memory,
    Image,
    Cpu,
    Module,
    Platform,
    Features,
    InitialThread,
}

/// Values measured at entry independently of the loader's byte record.
#[derive(Clone, Copy)]
pub struct Entry {
    pub va: u64,
    pub bytes: u64,
    pub magic: u64,
    pub hwid: u64,
    pub machine: u16,
    pub pc: u64,
    pub sp: u64,
    pub root_pa: u64,
    pub page_shift: u8,
    pub va_bits: u8,
    pub supported: u64,
}

impl Entry {
    /// Check register arguments before the adapter reads any boot data.
    pub fn check(&self) -> Result<(), Error> {
        if self.magic != MAGIC
            || self.va & 63 != 0
            || !(HEADER as u64..=MAX_BYTES as u64).contains(&self.bytes)
            || self.bytes & 7 != 0
            || !(32..64).contains(&self.va_bits)
            || !high(self.va, self.va_bits)
            || self.va.checked_add(self.bytes).is_none()
        {
            return Err(Error::Arguments);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub pa: u64,
    pub va: u64,
    pub bytes: u64,
    pub kind: u16,
    pub attr: u16,
    pub flags: u32,
    pub node: u32,
    pub resource: u32,
}

impl Memory {
    fn contains_va(&self, base: u64, bytes: u64) -> bool {
        self.va != 0 && contains(self.va, self.bytes, base, bytes)
    }

    fn contains_pa(&self, base: u64, bytes: u64) -> bool {
        contains(self.pa, self.bytes, base, bytes)
    }
}

fn contains(start: u64, size: u64, base: u64, len: u64) -> bool {
    base.checked_sub(start)
        .and_then(|offset| offset.checked_add(len))
        .is_some_and(|end| end <= size)
}

fn high(va: u64, bits: u8) -> bool {
    va >= u64::MAX << (bits - 1)
}

#[derive(Clone, Copy, Debug)]
pub struct Cpu {
    pub hwid: u64,
    pub index: u32,
    pub flags: u32,
    pub node: u32,
    pub stack_top: u64,
    pub stack_bytes: u64,
    pub local: u64,
    pub local_bytes: u64,
}

#[derive(Clone, Copy)]
pub struct Module {
    pub id: u32,
    pub kind: u16,
    pub flags: u16,
    pub pa: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy)]
pub struct BootInfo<'a> {
    data: &'a [u8],
    memory: &'a [u8],
    cpus: &'a [u8],
    modules: &'a [u8],
    scale: crate::clock::ClockScale,
    features: u64,
}

fn u16_at(record: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([record[offset], record[offset + 1]])
}
fn u32_at(record: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(core::array::from_fn(|i| record[offset + i]))
}
fn u64_at(record: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(core::array::from_fn(|i| record[offset + i]))
}

fn table(data: &[u8], offset: usize, count: usize, stride: usize) -> Result<Range<usize>, Error> {
    if count == 0 && offset == 0 {
        return Ok(0..0);
    }
    let len = count.checked_mul(stride).ok_or(Error::Tables)?;
    let end = offset.checked_add(len).ok_or(Error::Tables)?;
    if count == 0 || offset < HEADER || offset & 7 != 0 || end > data.len() {
        return Err(Error::Tables);
    }
    Ok(offset..end)
}

fn overlaps<T: Ord>(a: &Range<T>, b: &Range<T>) -> bool {
    a.start < b.end && b.start < a.end
}

impl<'a> BootInfo<'a> {
    /// Validate all tables, lifetimes, fixed capacities and entry mappings.
    /// No hardware changes or grant creation occur on error.
    pub fn parse(data: &'a [u8], entry: Entry) -> Result<Self, Error> {
        entry.check()?;
        if entry.bytes != data.len() as u64
            || data[..4] != *b"GBI1"
            || u32_at(data, 4) != 1
            || u32_at(data, 8) as usize != data.len()
            || u16_at(data, 12) != HEADER as u16
            || u16_at(data, 14) != entry.machine
            || u64_at(data, 40) != entry.va
            || u64_at(data, 48) != entry.pc
            || u64_at(data, 56) != entry.hwid
            || u64_at(data, 88) != entry.root_pa
            || u64_at(data, 120) == 0
            || data[232..256].iter().any(|&b| b != 0)
        {
            return Err(Error::Header);
        }
        let scale = crate::clock::ClockScale::new(u64_at(data, 112)).ok_or(Error::Header)?;
        let clock = match entry.machine {
            62 => 1,
            183 => 2,
            243 => 3,
            258 => 4,
            _ => return Err(Error::Geometry),
        };
        if !(12..=16).contains(&entry.page_shift)
            || data[164] != entry.page_shift
            || data[165] != entry.va_bits
            || !(32..=56).contains(&data[166])
            || !matches!(data[167], 1 | 2)
            || u32_at(data, 220) != clock
        {
            return Err(Error::Geometry);
        }
        let available = u64_at(data, 24);
        let features = available & entry.supported;
        if available & !0x1fff != 0
            || u64_at(data, 16) & !features != 0
            || [available, features].into_iter().any(|mask| {
                (mask & 0x1000 != 0 && mask & 0x800 == 0)
                    || (mask & 0x800 != 0
                        && (mask & 8 == 0 || entry.machine != 183 || entry.page_shift != 12))
            })
        {
            return Err(Error::Features);
        }
        let span = |off, width, max| {
            let count = u32_at(data, off + 4) as usize;
            if count > max {
                return Err(Error::Capacity);
            }
            table(data, u32_at(data, off) as usize, count, width)
        };
        let mut ranges: [Range<usize>; 4 + MAX_MODULES] = core::array::from_fn(|_| 0..0);
        ranges[0] = span(128, 48, MAX_RANGES)?;
        ranges[1] = span(136, 64, MAX_CPUS)?;
        ranges[2] = span(144, 48, MAX_MODULES)?;
        ranges[3] = span(152, 1, 32)?;
        if ranges[0].is_empty() || ranges[1].is_empty() || !matches!(ranges[3].len(), 0 | 32) {
            return Err(Error::Tables);
        }
        let boot = Self {
            data,
            memory: &data[ranges[0].clone()],
            cpus: &data[ranges[1].clone()],
            modules: &data[ranges[2].clone()],
            scale,
            features,
        };
        for (i, r) in boot.modules.as_chunks::<48>().0.iter().enumerate() {
            let n = u16_at(r, 28) as usize;
            let name = table(data, u32_at(r, 24) as usize, n, 1)?;
            if !(1..=255).contains(&n)
                || data[name.clone()].contains(&0)
                || core::str::from_utf8(&data[name.clone()]).is_err()
                || r[30..].iter().any(|&b| b != 0)
            {
                return Err(Error::Module);
            }
            ranges[4 + i] = name;
        }
        ranges.sort_unstable_by_key(|r| r.start);
        let mut end = HEADER;
        for r in ranges.iter().filter(|r| !r.is_empty()) {
            if end > r.start || data[end..r.start].iter().any(|&b| b != 0) {
                return Err(Error::Tables);
            }
            end = r.end;
        }
        if data[end..].iter().any(|&b| b != 0) {
            return Err(Error::Tables);
        }
        boot.check_memory(&entry)?;
        boot.check_threads(&entry)?;
        Ok(boot)
    }

    fn check_memory(&self, entry: &Entry) -> Result<(), Error> {
        let page = self.page();
        let mut pa_end = 0;
        let mut image_bytes = 0;
        let mut modules = 0;
        let mut has_pool = false;
        for (i, r) in self.memory().enumerate() {
            if !(FREE..=DEFERRED).contains(&r.kind)
                || r.bytes == 0
                || (r.pa | r.va | r.bytes) & (page - 1) != 0
                || r.pa < pa_end
                || r.flags & !63 != 0
                || r.flags & 6 == 6
                || (r.va == 0 && r.flags & 7 != 0)
                || (r.va != 0
                    && (r.flags & 1 == 0
                        || !high(r.va, self.va_bits())
                            && !(r.kind == RESERVED && r.flags == 5 && r.va == r.pa)))
                || r.attr > 3
                || (r.flags & 32 != 0 && !matches!(r.kind, MODULE | MMIO))
                || (r.flags & 8 != 0 && matches!(r.kind, IMAGE..=MODULE))
                || u64_at(self.memory, i * 48 + 40) != 0
            {
                return Err(Error::Memory);
            }
            pa_end = r.pa.checked_add(r.bytes).ok_or(Error::Memory)?;
            if pa_end > (1 << self.pa_bits()) {
                return Err(Error::Memory);
            }
            if r.va != 0 {
                let region = r.va..r.va.checked_add(r.bytes).ok_or(Error::Memory)?;
                if self
                    .memory()
                    .take(i)
                    .any(|prev| prev.va != 0 && overlaps(&(prev.va..prev.va + prev.bytes), &region))
                {
                    return Err(Error::Memory);
                }
            }
            match r.kind {
                FREE if r.attr > 1 || r.flags & 6 != 0 => return Err(Error::Memory),
                IMAGE => {
                    if !matches!(r.flags, 1 | 3 | 5)
                        || r.attr != 0
                        || self.image_pa().checked_add(image_bytes) != Some(r.pa)
                        || self.image_va().checked_add(image_bytes) != Some(r.va)
                    {
                        return Err(Error::Image);
                    }
                    image_bytes += r.bytes;
                }
                BOOT_DATA | BOOT_TABLES | BOOTSTRAP | POOL if r.attr != 0 => {
                    return Err(Error::Memory);
                }
                POOL if r.flags == 3 => has_pool = true,
                DEFERRED if r.va!=0 || r.flags&7!=0 || (matches!(r.resource,8|9) && (r.attr!=0 || r.flags!=0 || r.bytes!=if r.resource==8{2<<20}else{256<<20} || r.pa%r.bytes!=0 || r.pa==0 || self.memory().take(i).any(|p|p.kind==DEFERRED && p.resource==r.resource)))=>return Err(Error::Memory),
                MMIO if r.attr != 2 || r.flags & 4 != 0 => return Err(Error::Memory),
                MODULE => {
                    if r.flags & 6 != 0 || r.resource == 0 {
                        return Err(Error::Module);
                    }
                    modules += 1;
                }
                _ => {}
            }
        }
        let exec = |va| {
            self.memory()
                .any(|r| r.kind == IMAGE && r.flags == 5 && r.contains_va(va, 4))
        };
        if !has_pool
            || !self.memory().any(|r| {
                r.kind == BOOT_DATA
                    && r.contains_va(entry.va, entry.bytes)
                    && r.pa + (entry.va - r.va) == u64_at(self.data, 32)
            })
            || entry.root_pa & (page - 1) != 0
            || !self
                .memory()
                .any(|r| r.kind == BOOT_TABLES && r.contains_pa(entry.root_pa, page))
        {
            return Err(Error::Memory);
        }
        if image_bytes == 0
            || image_bytes != u64_at(self.data, 80)
            || !exec(entry.pc)
            || !exec(self.first_pc())
        {
            return Err(Error::Image);
        }
        if modules != self.modules.len() / 48 {
            return Err(Error::Module);
        }
        for (i, m) in self.modules().enumerate() {
            if m.id == 0
                || m.bytes == 0
                || !(1..=3).contains(&m.kind)
                || m.flags & !1 != 0
                || self.modules().take(i).any(|prev| prev.id == m.id)
                || !self.memory().any(|r| {
                    r.kind == MODULE
                        && r.resource == m.id
                        && r.contains_pa(m.pa, m.bytes)
                        && r.flags >> 5 == m.flags as u32
                })
            {
                return Err(Error::Module);
            }
        }
        let platform_pa = u64_at(self.data, 96);
        let platform_len = u64_at(self.data, 104);
        match u32_at(self.data, 160) {
            0 if platform_pa == 0 && platform_len == 0 => {}
            1 | 2
                if platform_len > 0
                    && self.memory().any(|r| {
                        r.kind == RESERVED
                            && r.flags == 1
                            && r.contains_pa(platform_pa, platform_len)
                    }) => {}
            _ => return Err(Error::Platform),
        }
        Ok(())
    }

    fn check_threads(&self, entry: &Entry) -> Result<(), Error> {
        let page = self.page();
        let mut regions: [Range<u64>; MAX_CPUS * 2 + 3] = core::array::from_fn(|_| 0..0);
        let mut next = 0;
        let mut reserve = |base: u64, bytes: u64, rights: u32| {
            let region = base..base.checked_add(bytes).ok_or(Error::Memory)?;
            if bytes == 0
                || bytes & (page - 1) != 0
                || !self
                    .memory()
                    .any(|r| r.kind == BOOTSTRAP && r.flags == rights && r.contains_va(base, bytes))
                || regions[..next].iter().any(|r| overlaps(&region, r))
            {
                return Err(Error::Memory);
            }
            regions[next] = region;
            next += 1;
            Ok(())
        };
        let stack = |top: u64, bytes: u64| {
            if bytes < 16384 || top & 15 != 0 {
                return Err(Error::Memory);
            }
            top.checked_sub(bytes).ok_or(Error::Memory)
        };
        let mut found = false;
        for (i, c) in self.cpus().enumerate() {
            if c.index as usize != i
                || c.flags & !3 != 0
                || self.cpus().take(i).any(|prev| prev.hwid == c.hwid)
                || u32_at(self.cpus, i * 64 + 20) != 0
                || u64_at(self.cpus, i * 64 + 56) != 0
            {
                return Err(Error::Cpu);
            }
            if c.flags & 1 != 0 {
                if found || c.flags != 3 || c.hwid != entry.hwid || c.stack_top != entry.sp {
                    return Err(Error::Cpu);
                }
                found = true;
            }
            reserve(stack(c.stack_top, c.stack_bytes)?, c.stack_bytes, 3)?;
            reserve(c.local, c.local_bytes, 3)?;
        }
        if !found {
            return Err(Error::Cpu);
        }
        if !(3..=12).contains(&self.order())
            || self.first_budget() == 0
            || self.first_budget() > self.first_period()
            || (self.tx() | self.rx()) & (page - 1) != 0
        {
            return Err(Error::InitialThread);
        }
        let stack_bytes = u64_at(self.data, 224);
        reserve(stack(self.first_sp(), stack_bytes)?, stack_bytes, 3)?;
        reserve(self.tx(), self.window_bytes(), 3)?;
        reserve(self.rx(), self.window_bytes(), 1)?;
        Ok(())
    }

    pub fn memory(&self) -> impl Iterator<Item = Memory> + '_ {
        self.memory.as_chunks::<48>().0.iter().map(|r| Memory {
            pa: u64_at(r, 0),
            va: u64_at(r, 8),
            bytes: u64_at(r, 16),
            kind: u16_at(r, 24),
            attr: u16_at(r, 26),
            flags: u32_at(r, 28),
            node: u32_at(r, 32),
            resource: u32_at(r, 36),
        })
    }

    pub fn cpus(&self) -> impl Iterator<Item = Cpu> + '_ {
        self.cpus.as_chunks::<64>().0.iter().map(|r| Cpu {
            hwid: u64_at(r, 0),
            index: u32_at(r, 8),
            flags: u32_at(r, 12),
            node: u32_at(r, 16),
            stack_top: u64_at(r, 24),
            stack_bytes: u64_at(r, 32),
            local: u64_at(r, 40),
            local_bytes: u64_at(r, 48),
        })
    }

    pub fn modules(&self) -> impl Iterator<Item = Module> + '_ {
        self.modules.as_chunks::<48>().0.iter().map(|r| Module {
            id: u32_at(r, 0),
            kind: u16_at(r, 4),
            flags: u16_at(r, 6),
            pa: u64_at(r, 8),
            bytes: u64_at(r, 16),
        })
    }

    /// Returns the validated, read-only, dedicated platform description.
    pub fn platform(&self) -> Option<(u32, Memory, u64)> {
        let kind = u32_at(self.data, 160);
        let pa = u64_at(self.data, 96);
        let len = u64_at(self.data, 104);
        self.memory()
            .find(|r| {
                kind != 0
                    && r.kind == RESERVED
                    && r.pa == pa
                    && r.flags == 1
                    && r.bytes == len.next_multiple_of(self.page())
            })
            .map(|r| (kind, r, len))
    }

    pub fn machine(&self) -> u16 {
        u16_at(self.data, 14)
    }
    pub fn features(&self) -> u64 {
        self.features
    }
    pub fn page_shift(&self) -> u8 {
        self.data[164]
    }
    pub fn page(&self) -> u64 {
        1 << self.page_shift()
    }
    pub fn va_bits(&self) -> u8 {
        self.data[165]
    }
    pub fn pa_bits(&self) -> u8 {
        self.data[166]
    }
    pub fn mode(&self) -> u8 {
        self.data[167]
    }
    pub fn image_pa(&self) -> u64 {
        u64_at(self.data, 64)
    }
    pub fn image_va(&self) -> u64 {
        u64_at(self.data, 72)
    }
    pub fn first_pc(&self) -> u64 {
        u64_at(self.data, 168)
    }
    /// Pinned private stack of the initial subject, disjoint from all
    /// per-CPU stacks. The boot validator checked both endpoints.
    pub fn first_stack(&self) -> core::ops::Range<u64> {
        let top = self.first_sp();
        top - u64_at(self.data, 224)..top
    }
    pub fn first_sp(&self) -> u64 {
        u64_at(self.data, 176)
    }
    pub fn tx(&self) -> u64 {
        u64_at(self.data, 184)
    }
    pub fn rx(&self) -> u64 {
        u64_at(self.data, 192)
    }
    pub fn first_budget(&self) -> u64 {
        u64_at(self.data, 200)
    }
    pub fn first_period(&self) -> u64 {
        u64_at(self.data, 208)
    }
    pub fn order(&self) -> u32 {
        u32_at(self.data, 216)
    }
    pub fn clock_hz(&self) -> u64 {
        self.scale.hz()
    }
    pub fn clock_scale(&self) -> crate::clock::ClockScale {
        self.scale
    }
    pub fn nonce(&self) -> u64 {
        u64_at(self.data, 120)
    }
    pub fn boot_cpu(&self) -> u64 {
        u64_at(self.data, 56)
    }
    pub fn cpu_count(&self) -> u64 {
        (self.cpus.len() / 64) as u64
    }
    pub fn window_bytes(&self) -> u64 {
        (2048 + (128u64 << self.order())).next_multiple_of(self.page())
    }
}
