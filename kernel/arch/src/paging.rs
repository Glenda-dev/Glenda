//! Private boot page tables. All pages, roots included, come from the declared
//! CorePool. No FreeRAM is implicitly used to expand the page table arena.

use crate::{
    machine,
    platform::{RX_WRITER, UART},
};
use glenda_core::boot::{
    BOOT_DATA, BOOT_TABLES, BOOTSTRAP, BootInfo, FREE, IMAGE, MMIO, Memory, POOL,
};

pub const PAGE: u64 = 4096;
pub const BIG: u64 = 2 << 20;
pub const USER: u32 = 1 << 31;
// This marker exists only at level 21 and cannot be mistaken for a
// page-aligned PA. Software walkers must explicitly treat it as a hole.
pub const RESERVED: u64 = 2;

/// The primary mapping and address-conversion authority are deliberately
/// separate. Only the initial conversion path needs a direct map of FreeRAM.
pub struct Tables {
    pool: Memory,
    used: u64,
    recycled: Option<u64>,
    pub root: u64,
    pub low: u64,
    pub mapped: u64,
}

impl Tables {
    /// High-water mark in this table arena, including any recycled pages.
    pub(crate) fn bytes_used(&self) -> u64 {
        self.used
    }

    fn blank(pool: Memory) -> Result<Self, &'static str> {
        let mut tables = Self {
            pool,
            used: 0,
            recycled: None,
            root: 0,
            low: 0,
            mapped: 0,
        };
        tables.root = tables.allocate()?;
        tables.low = tables.allocate()?;
        Ok(tables)
    }

    /// Consume the boot allocator before handing its unused suffix to the
    /// first subject. No new permanent mappings can be allocated afterwards.
    pub fn take_tail(self, bytes: u64) -> Result<Memory, &'static str> {
        let start = self.pool.bytes.checked_sub(bytes).ok_or("small CorePool")?;
        if start < self.used || start & (PAGE - 1) != 0 {
            return Err("CorePool exhausted");
        }
        Ok(Memory {
            pa: self.pool.pa + start,
            va: self.pool.va + start,
            bytes,
            ..self.pool
        })
    }

    /// Only resident kernel code/data, the first subject's active stack and
    /// the diagnostic console survive the switch. In particular there is no
    /// CorePool, FreeRAM, page table or module file alias in the new root.
    pub fn temporary(info: &BootInfo<'_>, pool: Memory) -> Result<Self, &'static str> {
        let mut tables = Self::blank(pool)?;
        for r in info.memory() {
            if r.kind == IMAGE
                || (r.kind == BOOTSTRAP
                    && r.va < info.first_sp()
                    && info.first_sp() - r.va <= r.bytes)
                || (r.kind == MMIO && r.va == UART)
            {
                tables.map(tables.root, r.va, r.pa, r.bytes, r.flags, r.attr)?;
            }
        }
        Ok(tables)
    }

    pub fn new(info: &BootInfo<'_>) -> Result<Self, &'static str> {
        let pool = info
            .memory()
            .find(|r| r.kind == POOL && r.flags == 3)
            .ok_or("missing pool")?;
        let mut tables = Self::blank(pool)?;
        let mut has_uart = false;
        for r in info.memory() {
            if r.kind == FREE {
                // Page tables for unsupported RAM beyond the architectural
                // window are never synthesized from a wrapped address.
                if r.attr != 0 {
                    continue;
                }
                let Some(va) = machine::DIRECT.checked_add(r.pa) else {
                    continue;
                };
                if va
                    .checked_add(r.bytes)
                    .is_none_or(|end| end > info.image_va())
                {
                    continue;
                }
                tables.map(tables.root, va, r.pa, r.bytes, 3, 0)?;
                tables.mapped += r.bytes;
            } else if r.va >= machine::DIRECT && !matches!(r.kind, BOOT_DATA | BOOT_TABLES) {
                if r.va == UART && r.pa == machine::UART_PA && r.attr == 2 && r.flags & 7 == 3 {
                    has_uart = true;
                }
                tables.map(tables.root, r.va, r.pa, r.bytes, r.flags, r.attr)?;
                if info.rx() >= r.va && info.rx() - r.va < r.bytes {
                    let pa = r.pa + (info.rx() - r.va);
                    tables.map(tables.root, RX_WRITER, pa, info.window_bytes(), 3, 0)?;
                }
            }
        }
        if !has_uart && machine::MACHINE != 62 {
            return Err("UART alias");
        }
        Ok(tables)
    }

    pub fn allocate(&mut self) -> Result<u64, &'static str> {
        if let Some(page) = self.recycled {
            let slot = self.slot(page, 0)?;
            // SAFETY: Only detached pages enter this list. All entries other
            // than the link in slot zero have already been cleared.
            unsafe {
                let next = slot.read();
                self.recycled = (next != u64::MAX).then_some(next);
                slot.write(0);
            }
            return Ok(page);
        }
        if self.used + PAGE > self.pool.bytes {
            return Err("table capacity");
        }
        let pa = self.pool.pa + self.used;
        let va = self.pool.va + self.used;
        self.used += PAGE;
        // SAFETY: The arena is exclusive RAM, writable in the active root,
        // and disjoint from the firmware, application, and stacks.
        // This newly reserved page has not been published to the walker.
        unsafe {
            core::ptr::write_bytes(va as *mut u8, 0, PAGE as usize);
        }
        Ok(pa)
    }

    pub fn page_va(&self, page: u64) -> Result<u64, &'static str> {
        Ok(self.slot(page, 0)? as u64)
    }

    fn slot(&self, page: u64, index: u64) -> Result<*mut u64, &'static str> {
        let offset = page.checked_sub(self.pool.pa).ok_or("bad table PA")?;
        if offset >= self.used || offset & (PAGE - 1) != 0 || index >= 512 {
            return Err("bad table offset");
        }
        Ok((self.pool.va + offset + 8 * index) as *mut u64)
    }

    pub fn map(
        &mut self,
        root: u64,
        mut va: u64,
        mut pa: u64,
        mut bytes: u64,
        flags: u32,
        attr: u16,
    ) -> Result<(), &'static str> {
        if (va | pa | bytes) & (PAGE - 1) != 0
            || va.checked_add(bytes).is_none()
            || pa.checked_add(bytes).is_none()
            || flags & 6 == 6
            || attr > 2
        {
            return Err("map geometry");
        }
        while bytes > 0 {
            // LoongArch pairs two 1 MiB translations for a 2 MiB leaf.
            // Keep user, executable and device mappings at 4 KiB there.
            let block = bytes >= BIG
                && (va | pa) & (BIG - 1) == 0
                && (machine::MACHINE != 258 || (flags == 3 && attr == 0));
            let shift = if block { 21 } else { 12 };
            let mut page = root;
            let mut level = machine::TOP;
            loop {
                let ptr = self.slot(page, (va >> level) & 511)?;
                // SAFETY: slot checks this initialized page belongs to our
                // pool. Only the boot CPU writes unpublished translations.
                let old = unsafe { ptr.read_volatile() };
                if level == shift {
                    if old != 0 {
                        return Err("overlapping map");
                    }
                    let leaf = machine::leaf(pa, flags, attr, block);
                    // SAFETY: As above. Descriptor written in one aligned store.
                    unsafe {
                        ptr.write_volatile(leaf);
                    }
                    break;
                }
                page = if old == 0 {
                    let next = self.allocate()?;
                    // SAFETY: The child has been zeroed and belongs to this root.
                    unsafe {
                        ptr.write_volatile(machine::table(next));
                    }
                    next
                } else {
                    machine::child(old).ok_or("table collision")?
                };
                level -= 9;
            }
            let step = 1 << shift;
            va += step;
            pa += step;
            bytes -= step;
        }
        Ok(())
    }
}

impl Tables {
    /// Copy only the kernel half, sharing immutable subordinate tables.
    /// The new address space owns the initially empty low half.
    pub fn private_root(&mut self) -> Result<u64, &'static str> {
        let root = self.allocate()?;
        if matches!(machine::MACHINE, 243 | 62) {
            let src = self.slot(self.root, 256)?;
            let dst = self.slot(root, 256)?;
            // SAFETY: Distinct, exclusively owned table pages. Both half-page
            // spans are initialized, aligned and not yet in use by hardware.
            unsafe {
                core::ptr::copy_nonoverlapping(src, dst, 256);
            }
        }
        Ok(root)
    }
}

impl Tables {
    fn entry(&self, page: u64, va: u64, shift: u32) -> Result<u64, i64> {
        let slot = self.slot(page, (va >> shift) & 511).map_err(|_| -14)?;
        // SAFETY: The slot is within an allocated, aligned table. Only the
        // masked boot CPU mutates this hierarchy.
        Ok(unsafe { slot.read_volatile() })
    }

    /// Return the descriptor and the first address past this leaf or hole.
    /// Sparse walks skip entire absent subtrees.
    pub fn lookup(&self, mut page: u64, va: u64) -> Result<(u64, u64), i64> {
        let mut shift = machine::TOP;
        loop {
            let value = self.entry(page, va, shift)?;
            if value == 0 || shift == 12 || (shift == 21 && value == RESERVED) {
                return Ok((value, ((va >> shift) + 1) << shift));
            }
            page = machine::child(value).ok_or(-14)?;
            shift -= 9;
        }
    }

    /// Obtain a writable entry in a detached tree. When an edit touches
    /// only part of a guard block, expand it into 512 inaccessible aliases
    /// of the pinned zero frame. This changes no observable permissions.
    fn path(&mut self, mut page: u64, va: u64, target: u32, zero: u64) -> Result<*mut u64, i64> {
        let mut shift = machine::TOP;
        loop {
            let slot = self.slot(page, (va >> shift) & 511).map_err(|_| -14)?;
            if shift == target {
                return Ok(slot);
            }
            let old = self.entry(page, va, shift)?;
            page = if old == 0 || (shift == 21 && old == RESERVED && zero != 0) {
                let next = self.allocate().map_err(|_| -12)?;
                if old == RESERVED {
                    let first = self.slot(next, 0).map_err(|_| -14)?;
                    // SAFETY: New, unpublished leaf table with 512 entries.
                    unsafe { core::slice::from_raw_parts_mut(first, 512).fill(zero) };
                }
                // SAFETY: An initialized, private child is ready for publication.
                unsafe { slot.write_volatile(machine::table(next)) };
                next
            } else {
                machine::child(old).ok_or(-14)?
            };
            shift -= 9;
        }
    }

    pub fn prepare(&mut self, root: u64, va: u64, block: bool, zero: u64) -> Result<(), i64> {
        self.path(root, va, if block { 21 } else { 12 }, zero)?;
        Ok(())
    }

    pub fn set_leaf(&mut self, root: u64, va: u64, value: u64) -> Result<(), i64> {
        let slot = self.path(root, va, 12, 0)?;
        // SAFETY: The caller retired prior translations and owns this slot.
        unsafe { slot.write_volatile(value) };
        Ok(())
    }

    /// Set or clear a whole 2 MiB guard. A previous leaf table may only
    /// be detached after its owner has cleared every resident mapping.
    pub fn guard(&mut self, root: u64, va: u64, reserve: bool) -> Result<(), i64> {
        if !va.is_multiple_of(BIG) {
            return Err(-22);
        }
        let slot = self.path(root, va, 21, 0)?;
        // SAFETY: The inactive root is exclusively owned by the caller.
        let old = unsafe { slot.read_volatile() };
        if old != 0 && old != RESERVED {
            let child = machine::child(old).ok_or(-14)?;
            let first = self.slot(child, 0).map_err(|_| -14)?;
            // SAFETY: The validated table page holds exactly 512 descriptors.
            if unsafe { core::slice::from_raw_parts(first, 512) }
                .iter()
                .any(|&v| v != 0)
            {
                return Err(-14);
            }
            // SAFETY: No live translations use this empty table.
            unsafe { slot.write_volatile(0) };
            self.recycle(child)?;
        }
        // SAFETY: Only invalid descriptors are published here.
        unsafe { slot.write_volatile(if reserve { RESERVED } else { 0 }) };
        Ok(())
    }

    fn recycle(&mut self, page: u64) -> Result<(), i64> {
        let slot = self.slot(page, 0).map_err(|_| -14)?;
        // SAFETY: The inactive page has no remaining parent or translations.
        unsafe { slot.write(self.recycled.unwrap_or(u64::MAX)) };
        self.recycled = Some(page);
        Ok(())
    }

    /// Reclaim empty descendants in an inactive root's private low half.
    pub fn prune(&mut self, page: u64, shift: u32, start: u64, end: u64) -> Result<(), i64> {
        let mut va = start;
        while va < end {
            let next = end.min(((va >> shift) + 1) << shift);
            let value = self.entry(page, va, shift)?;
            if value != 0 && !(shift == 21 && value == RESERVED) {
                let child = machine::child(value).ok_or(-14)?;
                if shift > 21 {
                    self.prune(child, shift - 9, va, next)?;
                }
                let first = self.slot(child, 0).map_err(|_| -14)?;
                // SAFETY: This entire, initialized page belongs to the
                // inactive private tree. The shared borrow ends before reuse.
                if unsafe { core::slice::from_raw_parts(first, 512) }
                    .iter()
                    .all(|&v| v == 0)
                {
                    let slot = self.slot(page, (va >> shift) & 511).map_err(|_| -14)?;
                    // SAFETY: Detach the empty table before recycling it.
                    unsafe { slot.write_volatile(0) };
                    self.recycle(child)?;
                }
            }
            va = next;
        }
        Ok(())
    }

    /// Called after pruning the entire private range. Drop the borrowed
    /// kernel half without touching its shared descendants.
    pub fn recycle_root(&mut self, root: u64) -> Result<(), i64> {
        let first = self.slot(root, 0).map_err(|_| -14)?;
        // SAFETY: This private root has been retired on the sole CPU.
        unsafe { first.write_bytes(0, 512) };
        self.recycle(root)
    }
}
