//! A serialized service owns page tables and frame leases. Parallel users
//! may access existing translations until the service closes their root.
//! A supervisor-only window provides checked access to resident frames.

mod cohort;
mod fabric;
mod file_pages;
#[cfg(target_arch = "riscv64")]
mod publication;
mod regions;
mod shm;
mod smaps;

use crate::{
    machine,
    pages::Pages,
    paging::{BIG, PAGE, RESERVED, Tables, USER, leaf::Walk},
};

use crate::pages::layout::{Layout, SMALL};

const FIRST: u64 = 0x10000;
const LIMIT: u64 = 1 << 38;
// The high bit belongs to the frame, not to an individual PTE. A
// shared file page remains shared through fork, mprotect and aliasing.
const SHARED: u16 = 1 << 15;
const DIRTY: u16 = 1 << 14;
const FILE: u16 = 1 << 13;
const REF_MASK: u16 = FILE - 1;
const WRITE: u64 = 2;
const EXEC: u64 = 4;
const X86: bool = machine::MACHINE == 62;
const RISCV: bool = machine::MACHINE == 243;
// Software-defined bits in Sv39 and AArch64 stage-1 descriptors.
const COW: u64 = if RISCV {
    1 << 8
} else if X86 {
    1 << 9
} else {
    1 << 55
};

// The second software PTE bit marks private leaves with unknown dirty
// history, or shared leaves backed by a SysV segment. Never part of a PA.
const TAG: u64 = COW << 1;

struct Metadata<'a> {
    refs: &'a mut [u16],
    lease: &'a mut [u64],
    roots: &'a mut [u64; 256],
}

enum Fill {
    Private,
    Shared,
    Lazy,
    File,
}

pub struct Vm {
    cohort: cohort::Cohort,
    external: Option<fabric::Mapping>,
    file_waiters: [Option<(u64, u64)>; 65],
    tables: Tables,
    pool: u64,
    window: u64,
    metadata: u64,
    count: usize,
    index_bits: u32,
    current: u64,
    slot: usize,
    // A scoped version for the currently selected service view. Selecting
    // any other root also invalidates the old loan, even after VA/PA reuse.
    view: u64,
    tracking: [bool; 256],
    store_root: u64,
    segments: [u64; 32],
    futex_leases: [u64; 65],
    user_live: bool,
    // None outside a batch. Some(true) requires local invalidation.
    batch_aliases: Option<bool>,
    available: usize,
    source: Pages,
}

#[derive(Clone, Copy)]
struct Frame {
    index: usize,
    perm: u64,
    cow: bool,
    tag: bool,
}

fn range(va: u64, bytes: u64) -> Result<u64, i64> {
    if va < FIRST || bytes == 0 || (va | bytes) & (PAGE - 1) != 0 {
        return Err(-22);
    }
    va.checked_add(bytes).filter(|&end| end <= LIMIT).ok_or(-22)
}

fn permissions(perm: u64) -> Result<u64, i64> {
    if perm > 7 || perm & (WRITE | EXEC) == WRITE | EXEC {
        return Err(-22);
    }
    // Both targets support a common set of R, RW and RX mappings.
    Ok(if perm == 0 { 0 } else { perm | 1 })
}

impl Vm {
    /// The host already mapped the service windows and the tables. The
    /// metadata prefix is never lent out. Keep each frame's alias on its
    /// own 4 KiB leaf for independent W^X and copy-on-write transitions.
    pub fn new(mut tables: Tables, layout: Layout, source: Pages) -> Result<Self, &'static str> {
        let prefix = layout.frames - layout.metadata;
        let count = (layout.user() / PAGE) as usize;
        let index_bits = if layout.volume == SMALL { 16 } else { 21 };
        if count > 1 << index_bits
            || count * 10 + 2048 > prefix as usize
            || !prefix.is_multiple_of(BIG)
            || !layout.metadata.is_multiple_of(BIG)
        {
            return Err("user pool geometry");
        }
        tables.map(tables.root, layout.window, layout.metadata, prefix, 3, 0)?;
        let window = layout.window + prefix;
        for offset in (0..layout.user()).step_by(PAGE as usize) {
            tables.map(
                tables.root,
                window + offset,
                layout.frames + offset,
                PAGE,
                3,
                0,
            )?;
        }
        let current = tables.private_root()?;
        machine::activate(tables.root, tables.low);
        let mut vm = Self {
            cohort: cohort::Cohort::new(),
            external: None,
            file_waiters: [None; 65],
            tables,
            pool: layout.frames,
            window,
            metadata: layout.window,
            count,
            index_bits,
            current,
            slot: 0,
            view: 1,
            tracking: [false; 256],
            store_root: 0,
            segments: [0; 32],
            futex_leases: [0; 65],
            user_live: false,
            batch_aliases: None,
            available: count,
            source,
        };
        // SAFETY: The checked metadata prefix is exclusively supervisor-owned.
        unsafe { (layout.window as *mut u8).write_bytes(0, count * 10 + 2048) };
        vm.metadata_mut().roots[0] = current;
        Ok(vm)
    }

    fn alias(&self, frame: Frame) -> u64 {
        self.window + frame.index as u64 * PAGE
    }

    pub fn total_bytes(&self) -> u64 {
        self.count as u64 * PAGE
    }

    pub fn claim(&mut self, epoch: u64) -> Result<(), &'static str> {
        file_pages::reset();
        self.source.start(self.pool, self.count, epoch)?;
        // Frame zero is permanently pinned and immutable. An untouched
        // stack can share it at every VA in every private root. The first
        // write uses exactly the same checked copy path as fork.
        let zero = self.allocate().map_err(|_| "zero frame")?;
        if zero.index != 0 {
            return Err("zero frame index");
        }
        // SAFETY: No user mapping has been published for this frame.
        unsafe { (self.alias(zero) as *mut u8).write_bytes(0, PAGE as usize) };
        self.alias_perm(zero, false)
            .map_err(|_| "zero frame alias")?;
        self.metadata_mut().refs[0] = u16::MAX;
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), &'static str> {
        crate::resident::parallel::quiesce();
        self.retire_user();
        let root = self.current;
        self.current = 0;
        self.destroy(root).map_err(|_| "final user root")?;
        if self.store_root != 0 {
            self.destroy(self.store_root)
                .map_err(|_| "shared memory backing root")?;
            self.store_root = 0;
        }
        let meta = self.metadata_mut();
        if meta.roots.iter().any(|&r| r != 0)
            || meta.refs[1..].iter().any(|&r| r != 0)
            || meta.lease[1..].iter().any(|&r| r != 0)
        {
            return Err("unreleased mappings");
        }
        let lease = meta.lease[0];
        meta.lease[0] = 0;
        meta.refs[0] = 0;
        if self.available + 1 != self.count {
            return Err("memory accounting");
        }
        self.source.give(lease);
        self.source.finish(self.count)?;
        self.available = self.count;
        Ok(())
    }

    fn metadata_mut(&mut self) -> Metadata<'_> {
        // SAFETY: The initialized prefix has room for all three disjoint
        // arrays. Roots and leases precede the narrower reference counts.
        unsafe {
            let roots = self.metadata as *mut [u64; 256];
            let lease = roots.add(1).cast::<u64>();
            let refs = lease.add(self.count).cast::<u16>();
            Metadata {
                roots: &mut *roots,
                lease: core::slice::from_raw_parts_mut(lease, self.count),
                refs: core::slice::from_raw_parts_mut(refs, self.count),
            }
        }
    }

    fn refs(&self, index: usize) -> u16 {
        self.frame_state(index) & REF_MASK
    }

    fn shared(&self, index: usize) -> bool {
        index != 0 && self.frame_state(index) & SHARED != 0
    }

    fn frame_state(&self, index: usize) -> u16 {
        // SAFETY: Same layout as metadata_mut, with a shared borrow.
        unsafe {
            let lease = (self.metadata as *const [u64; 256]).add(1).cast::<u64>();
            core::slice::from_raw_parts(lease.add(self.count).cast::<u16>(), self.count)[index]
        }
    }

    pub fn free_bytes(&self) -> u64 {
        self.available as u64 * PAGE
    }

    pub(crate) fn service_roots(&self) -> (u64, u64) {
        (self.tables.root, self.tables.low)
    }

    pub fn root(&self) -> u64 {
        self.current
    }

    /// Called immediately before tasks::run. Only the current private root
    /// may have cached translations. A batch of edits needs one publication.
    pub fn resume_root(&mut self) -> u64 {
        if !self.user_live {
            machine::publish_user(self.current);
            self.user_live = true;
        }
        self.current
    }

    /// Join readers of this specific root before changing its translations.
    /// The reader gate stays closed through the whole service operation.
    /// Readers retire their hardware roots before waiting for the service
    /// lock. Calling this while holding the VM lock therefore cannot block
    /// a reader's acknowledgment.
    fn edit_root(&mut self, root: u64) {
        self.invalidate_view();
        crate::resident::parallel::quiesce_root(root);
        self.retire_user();
    }

    fn invalidate_view(&mut self) {
        // Never roll a retired loan back into circulation.
        self.view = self.view.saturating_add(1);
    }

    pub(crate) fn view_version(&self) -> Result<u64, i64> {
        if self.view > i64::MAX as u64 {
            return Err(-75);
        }
        Ok(self.view)
    }

    /// Resident equivalent of Load32. The caller holds the VM loan from
    /// version comparison through translation and the single coherent load.
    /// An aligned word can never straddle a page. Keep external storage
    /// pinned by the same transient lease as ordinary checked copyin.
    pub(crate) fn load32(&self, va: u64, version: u64) -> Result<u64, i64> {
        if self.view_version()? != version {
            return Err(-116);
        }
        if !va.is_multiple_of(4) || !(FIRST..LIMIT).contains(&va) {
            return Err(-14);
        }
        let mut value = 0u32;
        // SAFETY: Only the initialized, naturally aligned kernel destination
        // is borrowed. Both normal frames and the fabric aperture preserve
        // page offsets, so the four-byte usercopy fragment is one u32 load.
        let out = unsafe { core::slice::from_raw_parts_mut((&raw mut value).cast(), 4) };
        use core::sync::atomic::{Ordering::SeqCst, fence};
        fence(SeqCst);
        self.read(va, out, false)?;
        fence(SeqCst);
        Ok(value.into())
    }

    /// Remove the local selector only. Selecting a different service view
    /// leaves other CPUs' live roots and pinned frames untouched.
    pub(crate) fn retire_user(&mut self) {
        if self.user_live {
            machine::retire_user(self.tables.root, self.tables.low);
            self.user_live = false;
        }
    }

    fn pa(&self, frame: Frame) -> u64 {
        self.pool + frame.index as u64 * PAGE
    }

    fn decode(&self, value: u64) -> Result<Frame, i64> {
        let tag = value & TAG != 0;
        let value = value & !TAG;
        // Invalid, nonzero entries hold the PA of a resident inaccessible page.
        let (pa, mut perm) = if value == RESERVED {
            (self.pool, 0)
        } else if value & 1 == 0 {
            (value, 0)
        } else if RISCV {
            ((value >> 10) << 12, (value >> 1) & 7)
        } else if machine::MACHINE == 258 {
            let exec = if value & (1 << 62) == 0 { EXEC } else { 0 };
            (value & 0x0000_ffff_ffff_f000, 1 | (value & WRITE) | exec)
        } else if X86 {
            let exec = if value >> 63 == 0 { EXEC } else { 0 };
            (value & 0x000f_ffff_ffff_f000, 1 | (value & WRITE) | exec)
        } else {
            let write = if value & (1 << 7) == 0 { WRITE } else { 0 };
            let exec = if value & (1 << 54) == 0 { EXEC } else { 0 };
            (value & 0x0000_ffff_ffff_f000, 1 | write | exec)
        };
        let cow = value & COW != 0;
        if cow {
            perm |= WRITE;
        }
        let index = (self
            .cohort
            .offset(pa)
            .or_else(|| pa.checked_sub(self.pool))
            .ok_or(-14)?
            / PAGE) as usize;
        if index >= self.count || self.refs(index) == 0 {
            return Err(-14);
        }
        Ok(Frame {
            index,
            perm,
            cow,
            tag,
        })
    }

    fn frame(&self, va: u64) -> Result<Frame, i64> {
        if !(FIRST..LIMIT).contains(&va) {
            return Err(-14);
        }
        self.decode(self.tables.lookup(self.current, va)?.0)
    }

    /// Translate one ordinary private output page while a scheduler reader
    /// pins this root. Leave every exceptional mapping to the normal VM path.
    /// No alias reference escapes and no PTE or tracking state is mutated.
    pub(crate) fn local_output(&self, root: u64, page: u64) -> Option<u64> {
        if !(FIRST..LIMIT).contains(&page)
            || !page.is_multiple_of(PAGE)
            || self.external.is_some()
            || self.cohort.live_worker(root)
        {
            return None;
        }
        let frame = self.decode(self.tables.lookup(root, page).ok()?.0).ok()?;
        // A private stack that has already taken its first-write fault
        // retains DIRTY until the next tracking interval. This is valid
        // output memory. A still-armed fault requires the ordinary VM
        // path, as do file pages, shared pages and all other refcounts.
        if frame.cow
            || frame.index == 0
            || frame.perm & (WRITE | EXEC) != WRITE
            || self.frame_state(frame.index) & !DIRTY != 1
            || self.cohort.address(frame.index).is_some()
        {
            return None;
        }
        Some(self.alias(frame))
    }

    pub fn protection(&self, va: u64, bytes: u64) -> Result<u64, i64> {
        let perm = self.frame(va)?.perm;
        if bytes != 0 {
            let end = range(va, bytes)?;
            let mut addr = va;
            while addr < end {
                let (value, next) = self.tables.lookup(self.current, addr)?;
                if value == 0 {
                    return Err(-12);
                }
                addr = next;
            }
        }
        Ok(perm)
    }

    fn install(&mut self, root: u64, va: u64, frame: Frame) -> Result<(), i64> {
        self.cohort.changed(root);
        let value = self.descriptor(frame)?;
        self.tables.set_leaf(root, va, value)
    }

    fn descriptor(&self, frame: Frame) -> Result<u64, i64> {
        if frame.perm & EXEC != 0 && self.cohort.active(frame.index) {
            return Err(-13);
        }
        let pa = self
            .cohort
            .address(frame.index)
            .unwrap_or_else(|| self.pa(frame));
        let value = if frame.perm == 0 {
            pa
        } else if frame.cow {
            machine::leaf(pa, USER | 1, 0, false) | COW
        } else {
            machine::leaf(pa, USER | frame.perm as u32, 0, false)
        };
        Ok(value | if frame.tag { TAG } else { 0 })
    }

    fn alias_perm(&mut self, frame: Frame, writable: bool) -> Result<(), i64> {
        let flags = if writable { 3 } else { 1 };
        let value = machine::leaf(self.pa(frame), flags, 0, false);
        // Only access permissions change. Flush the supervisor translation
        // before any subsequent access or return to an executable user page.
        // Hardware on x86 sets Accessed and Dirty independently of permissions.
        let ignored = if X86 { (1 << 5) | (1 << 6) } else { 0 };
        if self.tables.lookup(self.tables.root, self.alias(frame))?.0 & !ignored != value {
            self.tables
                .set_leaf(self.tables.root, self.alias(frame), value)?;
            if let Some(changed) = &mut self.batch_aliases {
                *changed = true;
            } else {
                machine::invalidate_alias(self.alias(frame));
            }
        }
        Ok(())
    }

    fn allocate(&mut self) -> Result<Frame, i64> {
        let slot = self.available.checked_sub(1).ok_or(-12)?;
        let key = self.source.take(self.available);
        self.available = slot;
        let bits = self.index_bits;
        let index = (key & ((1 << bits) - 1)) as usize;
        let meta = self.metadata_mut();
        if index >= meta.lease.len()
            || key >> bits & 1 == 0
            || meta.lease[index] != 0
            || meta.refs[index] != 0
        {
            crate::platform::fail("out of grant or duplicate frame");
        }
        meta.lease[index] = key;
        meta.refs[index] = 1;
        let frame = Frame {
            index,
            perm: 3,
            cow: false,
            tag: false,
        };
        self.alias_perm(frame, true)?;
        Ok(frame)
    }

    fn release(&mut self, frame: Frame) {
        if frame.index == 0 {
            return;
        }
        let meta = self.metadata_mut();
        meta.refs[frame.index] -= 1;
        if meta.refs[frame.index] & REF_MASK == 0 {
            meta.refs[frame.index] = 0;
            let key = core::mem::take(&mut meta.lease[frame.index]);
            self.cohort.forget(frame.index);
            self.source.give(key);
            self.available += 1;
        }
    }

    fn change(&mut self, va: u64, frame: Frame, perm: u64) -> Result<(), i64> {
        self.change_with(va, frame, perm, |alias| machine::publish_code(alias, PAGE))
    }

    fn change_with(
        &mut self,
        va: u64,
        mut frame: Frame,
        perm: u64,
        publish: impl FnOnce(u64),
    ) -> Result<(), i64> {
        frame.perm = perm;
        let shared = self.shared(frame.index);
        if shared && perm & EXEC != 0 {
            return Err(-13);
        }
        // Ordinary eager private mappings do not trap every first write.
        // A later query cannot reconstruct stores to these leaves.
        let state = self.frame_state(frame.index);
        let clean = state & DIRTY == 0;
        frame.cow = perm & WRITE != 0
            && ((shared || self.tracking[self.slot]) && clean || !shared && state & REF_MASK > 1);
        if !frame.cow && clean && perm & WRITE != 0 {
            frame.tag = true;
        }
        // The exclusive, non-executable alias can stay writable while the
        // user leaf traps. Kernel copyout also checks frame.cow. Fork
        // must revoke the alias even if the user leaf already traps.
        self.alias_perm(
            frame,
            shared || (perm & WRITE != 0 && frame.index != 0 && state & REF_MASK == 1),
        )?;
        if perm & EXEC != 0 {
            publish(self.alias(frame));
        }
        self.install(self.current, va, frame)
    }

    // lookup skips holes and whole guard blocks. Guard blocks have no
    // physical frames to credit when calculating replacement capacity.
    fn map_capacity(&self, mut va: u64, end: u64, replace: bool) -> Result<u64, i64> {
        let mut capacity = self.available as u64;
        while va < end {
            let (value, next) = self.tables.lookup(self.current, va)?;
            if value != 0 {
                let frame = self.decode(value)?;
                if !replace {
                    return Err(-17);
                }
                capacity += u64::from(self.refs(frame.index) == 1);
            }
            va = next;
        }
        Ok(capacity)
    }

    pub fn reserve_zero(&mut self, va: u64, bytes: u64) -> Result<(), i64> {
        self.map_inner(va, bytes, 3, false, Fill::Lazy)
    }

    pub fn map(&mut self, va: u64, bytes: u64, perm: u64, flags: u64) -> Result<(), i64> {
        // Large RW areas start as read-only aliases of the pinned zero
        // frame. Both user writes and file population via copy-out take
        // the normal checked CoW path. Keep small mappings eager.
        let shared = flags & 2 != 0;
        // A private file fill starts on immutable zero aliases. The signed
        // caller installs the final R/RX rights before releasing this root.
        let staging = flags & 4 != 0;
        if flags > 5 || ((shared || staging) && perm != 3) {
            return Err(-22);
        }
        let fill = if shared {
            Fill::Shared
        } else if bytes >= BIG {
            Fill::Lazy
        } else if staging {
            Fill::File
        } else {
            Fill::Private
        };
        self.map_inner(va, bytes, perm, flags & 1 != 0, fill)
    }

    fn map_inner(
        &mut self,
        va: u64,
        bytes: u64,
        perm: u64,
        replace: bool,
        fill: Fill,
    ) -> Result<(), i64> {
        let end = range(va, bytes)?;
        let perm = permissions(perm)?;
        let shared = matches!(fill, Fill::Shared);
        let zero = perm == 0 || (perm == 3 && matches!(fill, Fill::Lazy | Fill::File));
        let capacity = self.map_capacity(va, end, replace)?;
        // Preserve the ordinary capacity check before replacing an old mapping.
        if (!zero || matches!(fill, Fill::File)) && bytes / PAGE > capacity {
            return Err(-12);
        }
        self.edit_root(self.current);
        // Allocate all required table paths before clearing MAP_FIXED's
        // previous contents. A split retains the guard on every page.
        for addr in regions::leaf_starts(va, end) {
            let block = perm == 0 && addr.is_multiple_of(BIG) && end - addr >= BIG;
            if let Err(e) = self.tables.prepare(self.current, addr, block, self.pool) {
                self.tables.prune(self.current, machine::TOP, va, end)?;
                return Err(e);
            }
        }
        if replace {
            self.clear(self.current, va, end)?;
        }
        let mut addr = va;
        while addr < end {
            if perm == 0 && addr.is_multiple_of(BIG) && end - addr >= BIG {
                self.tables.guard(self.current, addr, true)?;
                addr += BIG;
                continue;
            }
            if zero {
                self.install(
                    self.current,
                    addr,
                    Frame {
                        index: 0,
                        perm,
                        cow: perm == 3,
                        tag: false,
                    },
                )?;
            } else {
                let frame = self.allocate()?;
                if shared {
                    self.metadata_mut().refs[frame.index] |= SHARED;
                }
                // SAFETY: No remaining owners or translations except this
                // writable kernel alias. Clear before publishing the page.
                unsafe { (self.alias(frame) as *mut u8).write_bytes(0, PAGE as usize) };
                self.change(addr, frame, perm)?;
            }
            addr += PAGE;
        }
        Ok(())
    }

    // As in fork, the low root stays detached and no data is written
    // through the affected aliases during the walk. Permission changes
    // preserve the PA and memory type. Retire even a failed prefix before
    // allowing a copy, recycling a page, or resuming user execution.
    fn edit_aliases(
        &mut self,
        bytes: u64,
        edit: impl FnOnce(&mut Self) -> Result<(), i64>,
    ) -> Result<(), i64> {
        // Batch medium-sized ELF segments without paying for a full TLB
        // flush on small mappings. This is independent of the guard size.
        if bytes < 128 * 1024 {
            return edit(self);
        }
        self.retire_user();
        self.batch_aliases = Some(false);
        let result = edit(self);
        // User translations retired before this batch. Only a supervisor
        // alias change requires an additional local flush, even on error.
        if self.batch_aliases.take() == Some(true) {
            machine::activate(self.tables.root, self.tables.low);
        }
        result
    }

    fn clear(&mut self, root: u64, va: u64, end: u64) -> Result<(), i64> {
        self.cohort.changed(root);
        self.edit_aliases(end - va, |vm| vm.clear_range(root, va, end))
    }

    fn clear_range(&mut self, root: u64, mut va: u64, end: u64) -> Result<(), i64> {
        let mut walk = Walk::new(root);
        while va < end {
            let (value, next) = walk.read(&self.tables, va)?;
            if value == RESERVED {
                if next > end {
                    return Err(-14);
                }
                self.tables.guard(root, va, false)?;
            } else if value != 0 {
                let frame = self.decode(value)?;
                walk.write(&mut self.tables, va, 0)?;
                // Only the last owner may restore a writable pool alias.
                // Never alter the pinned zero page or any live CoW sibling.
                if self.batch_aliases.is_some()
                    && frame.index != 0
                    && self.refs(frame.index) == 1
                    && (frame.cow || frame.perm & WRITE == 0)
                {
                    self.alias_perm(frame, true)?;
                }
                self.release(frame);
            }
            va = next;
        }
        Ok(())
    }

    pub fn unmap(&mut self, va: u64, bytes: u64) -> Result<(), i64> {
        let end = range(va, bytes)?;
        self.edit_root(self.current);
        self.release_file(self.current, va, end)?;
        // At most two guard blocks straddle the range. Resolve them
        // before releasing frames so allocation failure is non-destructive.
        for edge in [va, end] {
            if !edge.is_multiple_of(BIG) && self.tables.lookup(self.current, edge)?.0 == RESERVED {
                self.tables.prepare(self.current, edge, false, self.pool)?;
            }
        }
        self.clear(self.current, va, end)?;
        self.tables.prune(self.current, machine::TOP, va, end)
    }

    /// Replace freshly allocated shared pages with another non-overlapping
    /// view of the same file. Never install private frames into another VM.
    pub fn alias_shared(&mut self, va: u64, bytes: u64, root: u64, source: u64) -> Result<(), i64> {
        let end = range(va, bytes)?;
        let src_end = range(source, bytes)?;
        self.root_slot(root)?;
        if root == self.current && va < src_end && source < end {
            return Err(-22);
        }
        self.edit_root(self.current);
        for dst in (va..end).step_by(PAGE as usize) {
            let old = self.frame(dst)?;
            let frame = self.decode(self.tables.lookup(root, source + (dst - va))?.0)?;
            if !self.shared(old.index)
                || !self.shared(frame.index)
                || self.refs(frame.index) >= REF_MASK
            {
                return Err(-22);
            }
            self.change(dst, frame, old.perm)?;
            self.metadata_mut().refs[frame.index] += 1;
            self.release(old);
        }
        Ok(())
    }

    pub fn protect(&mut self, va: u64, bytes: u64, perm: u64, file: bool) -> Result<(), i64> {
        let end = range(va, bytes)?;
        let perm = permissions(perm)?;
        self.edit_root(self.current);
        let mut addr = va;
        while addr < end {
            let (value, next) = self.tables.lookup(self.current, addr)?;
            if value == 0 {
                return Err(-12);
            }
            let old = self.decode(value)?;
            if perm & EXEC != 0 && (self.shared(old.index) || self.cohort.active(old.index)) {
                return Err(-13);
            }
            // A short read can leave entire zero pages in a small private
            // file mapping. Give these pages the same leases and FILE
            // accounting as eager population, before editing aliases.
            if file && bytes < BIG && old.index == 0 && old.cow {
                self.detach(addr, old, None)?;
            }
            if value == RESERVED && perm != 0 {
                self.tables.prepare(self.current, addr, false, self.pool)?;
            }
            addr = next;
        }
        self.edit_aliases(bytes, |vm| vm.protect_range(va, end, perm, file))
    }

    fn protect_range(&mut self, mut addr: u64, end: u64, perm: u64, file: bool) -> Result<(), i64> {
        // Drop inside edit_aliases while the user root is still detached.
        #[cfg(target_arch = "riscv64")]
        let mut code =
            (perm & EXEC != 0 && end - addr > PAGE).then(publication::Publication::default);
        while addr < end {
            let (value, next) = self.tables.lookup(self.current, addr)?;
            if value != RESERVED {
                let frame = self.decode(value)?;
                let mut frame = frame;
                if file && frame.index != 0 {
                    let state = &mut self.metadata_mut().refs[frame.index];
                    // The initial file load is clean relative to its backing.
                    if *state & !DIRTY == 1 {
                        *state &= !DIRTY;
                        frame.tag = false;
                    }
                    *state |= FILE;
                }
                // The low root is already detached. Replace the leaf directly.
                #[cfg(target_arch = "riscv64")]
                if let Some(batch) = &mut code {
                    self.change_with(addr, frame, perm, |alias| batch.stage(alias))?;
                    addr = next;
                    continue;
                }
                self.change(addr, frame, perm)?;
            }
            addr = next;
        }
        Ok(())
    }

    pub fn gap(&self, start: u64, bytes: u64, limit: u64) -> Result<u64, i64> {
        let mut va = start.max(FIRST).checked_next_multiple_of(PAGE).ok_or(-12)?;
        let mut candidate = va;
        let limit = limit.min(LIMIT);
        if bytes == 0 {
            return Err(-22);
        }
        let size = bytes.checked_next_multiple_of(PAGE).ok_or(-12)?;
        while candidate <= limit && size <= limit - candidate {
            if va >= candidate + size {
                return Ok(candidate);
            }
            let (value, next) = self.tables.lookup(self.current, va)?;
            if value != 0 {
                candidate = next;
            }
            va = next;
        }
        Err(-12)
    }

    /// The source is a service loan. Pinned user bytes can change while
    /// copying. Only a CoW transition requires a root barrier on copyout.
    pub fn write(&mut self, mut va: u64, mut src: &[u8], populate: Option<u64>) -> Result<(), i64> {
        if let Some(root) = populate {
            self.root_slot(root)?;
            // File population can refresh aliases in other address spaces.
            crate::resident::parallel::quiesce();
        }
        while !src.is_empty() {
            if populate.is_none() && self.external.is_some() {
                let n = self.file_fragment(va, src.len(), true, |ptr, n| {
                    // SAFETY: Writable, disjoint external fragment bounded by both ranges.
                    unsafe { crate::usercopy::fragment(src.as_ptr(), ptr, n) }
                })?;
                if n != 0 {
                    va += n as u64;
                    src = &src[n..];
                    continue;
                }
            }
            let mut frame = if let Some(root) = populate {
                if !(FIRST..LIMIT).contains(&va) {
                    return Err(-14);
                }
                self.decode(self.tables.lookup(root, va)?.0)?
            } else {
                self.frame(va)?
            };
            if populate.is_some() {
                // File data is supplied by the VFS, never a user pointer.
                // Refresh only shared pages, including read-only aliases.
                if !self.shared(frame.index) {
                    return Err(-14);
                }
            } else if frame.perm & WRITE == 0 {
                return Err(-14);
            } else if frame.cow {
                // A whole-page overwrite need not copy the old (often
                // pinned zero) frame first. Shared writes still need dirty
                // tracking and must remain visible to all aliases.
                if va.is_multiple_of(PAGE)
                    && let Some(page) = src.first_chunk::<{ PAGE as usize }>()
                    && !self.shared(frame.index)
                    && self.refs(frame.index) > 1
                {
                    self.edit_root(self.current);
                    self.detach(va, frame, Some(page))?;
                    va += PAGE;
                    src = &src[PAGE as usize..];
                    continue;
                }
                frame = self.resolve_cow(va & !(PAGE - 1), frame)?;
            }
            let offset = va % PAGE;
            let n = src.len().min((PAGE - offset) as usize);
            // SAFETY: permission was checked before creating either
            // the transient external alias or the private frame fragment.
            if !self
                .cohort
                .copy(frame.index, offset, n, true, |dst| unsafe {
                    crate::usercopy::fragment(src.as_ptr(), dst, n)
                })?
            {
                unsafe {
                    crate::usercopy::fragment(
                        src.as_ptr(),
                        (self.alias(frame) + offset) as *mut u8,
                        n,
                    )
                }
            }
            va += n as u64;
            src = &src[n..];
        }
        Ok(())
    }

    /// The exclusive loan is disjoint from user storage. The VM owner
    /// keeps each translation and transient backing lease stable. User
    /// writes can race this copy, so callers must validate the local copy.
    pub fn read(&self, mut va: u64, mut dst: &mut [u8], writeback: bool) -> Result<(), i64> {
        while !dst.is_empty() {
            if !writeback && self.external.is_some() {
                let n = self.file_fragment(va, dst.len(), false, |ptr, n| {
                    // SAFETY: Readable external fragment cannot overlap private kernel storage.
                    unsafe { crate::usercopy::fragment(ptr, dst.as_mut_ptr(), n) }
                })?;
                if n != 0 {
                    va += n as u64;
                    dst = &mut dst[n..];
                    continue;
                }
            }
            let frame = self.frame(va)?;
            if if writeback {
                !self.shared(frame.index)
            } else {
                frame.perm & 1 == 0
            } {
                return Err(-14);
            }
            let offset = va % PAGE;
            let n = dst.len().min((PAGE - offset) as usize);
            // SAFETY: the exclusive kernel slice cannot overlap either
            // the ordinary frame or the leased transient mapping.
            if !self
                .cohort
                .copy(frame.index, offset, n, false, |src| unsafe {
                    crate::usercopy::fragment(src, dst.as_mut_ptr(), n)
                })?
            {
                unsafe {
                    crate::usercopy::fragment(
                        (self.alias(frame) + offset) as *const u8,
                        dst.as_mut_ptr(),
                        n,
                    )
                }
            }
            va += n as u64;
            dst = &mut dst[n..];
        }
        Ok(())
    }

    pub fn empty(&mut self) -> Result<u64, i64> {
        let slot = self
            .metadata_mut()
            .roots
            .iter()
            .position(|&r| r == 0)
            .ok_or(-12)?;
        let root = self.tables.private_root().map_err(|_| -12)?;
        self.metadata_mut().roots[slot] = root;
        self.tracking[slot] = false;
        Ok(root)
    }

    fn root_slot(&mut self, root: u64) -> Result<usize, i64> {
        self.metadata_mut()
            .roots
            .iter()
            .position(|&r| r != 0 && r == root)
            .ok_or(-22)
    }

    pub fn select(&mut self, root: u64) -> Result<(), i64> {
        let slot = self.root_slot(root)?;
        self.slot = slot;
        if self.current != root {
            self.invalidate_view();
            self.retire_user();
            self.current = root;
        }
        Ok(())
    }

    pub fn destroy(&mut self, root: u64) -> Result<(), i64> {
        if root == self.current {
            return Err(-22);
        }
        let slot = self.root_slot(root)?;
        self.edit_root(root);
        self.release_file(root, FIRST, LIMIT)?;
        self.clear(root, FIRST, LIMIT)?;
        self.tables.prune(root, machine::TOP, FIRST, LIMIT)?;
        self.tables.recycle_root(root)?;
        self.metadata_mut().roots[slot] = 0;
        Ok(())
    }

    pub fn fork(&mut self) -> Result<u64, i64> {
        if self.cohort.live_worker(self.current)
            || self.external.is_some_and(|m| m.root == self.current)
        {
            return Err(-16);
        }
        let child = self.empty()?;
        let slot = self.root_slot(child)?;
        self.tracking[slot] = self.tracking[self.slot];
        self.edit_root(self.current);
        let result = self.share(child);
        // Neither process nor the kernel accesses the shared data during
        // this walk. Retire all writable aliases with one invalidation,
        // including the downgraded prefix if table allocation failed.
        machine::activate(self.tables.root, self.tables.low);
        if let Err(e) = result {
            // Parent mappings already downgraded stay copy-on-write. Their
            // next write can promote in place once the child is discarded.
            self.destroy(child)?;
            return Err(e);
        }
        Ok(child)
    }

    fn share(&mut self, child: u64) -> Result<(), i64> {
        let mut source = Walk::new(self.current);
        let mut target = Walk::new(child);
        let mut aliases = Walk::new(self.tables.root);
        let mut va = FIRST;
        while va < LIMIT {
            let (value, next) = source.read(&self.tables, va)?;
            if value == RESERVED {
                self.tables.guard(child, va, true)?;
            } else if value != 0 {
                let mut frame = self.decode(value)?;
                if self.refs(frame.index) == REF_MASK && frame.index != 0 {
                    return Err(-12);
                }
                if frame.perm & WRITE != 0
                    && frame.index != 0
                    && self.refs(frame.index) == 1
                    && !self.shared(frame.index)
                {
                    if !frame.cow {
                        frame.cow = true;
                        self.cohort.changed(self.current);
                        let leaf = self.descriptor(frame)?;
                        source.write(&mut self.tables, va, leaf)?;
                    }
                    let readonly = machine::leaf(self.pa(frame), 1, 0, false);
                    let alias = self.alias(frame);
                    aliases.write(&mut self.tables, alias, readonly)?;
                }
                self.cohort.changed(child);
                let leaf = self.descriptor(frame)?;
                target.write(&mut self.tables, va, leaf)?;
                // The shared bit stays intact even for multiple aliases.
                if frame.index != 0 {
                    self.metadata_mut().refs[frame.index] += 1;
                }
            }
            va = next;
        }
        Ok(())
    }

    /// Resolve only a write fault on a logically writable, shared page.
    pub fn cow(&mut self, va: u64) -> Result<bool, i64> {
        let frame = self.frame(va)?;
        let copied = !self.shared(frame.index) && self.refs(frame.index) > 1;
        self.resolve_cow(va, frame).map(|_| copied)
    }

    // Both callers hold the exclusive VM borrow from frame lookup through
    // installation. Return the installed frame for the kernel write path.
    fn resolve_cow(&mut self, va: u64, frame: Frame) -> Result<Frame, i64> {
        if !frame.cow {
            return Err(-14);
        }
        self.edit_root(self.current);
        if self.shared(frame.index) || self.refs(frame.index) == 1 {
            self.metadata_mut().refs[frame.index] |= DIRTY;
            let frame = Frame {
                cow: false,
                tag: false,
                ..frame
            };
            self.change(va, frame, frame.perm)?;
            return Ok(frame);
        }
        self.detach(va, frame, None)
    }

    fn detach(
        &mut self,
        va: u64,
        frame: Frame,
        contents: Option<&[u8; PAGE as usize]>,
    ) -> Result<Frame, i64> {
        if self.cohort.active(frame.index) {
            return Err(-16);
        }
        let private = self.allocate()?;
        self.metadata_mut().refs[private.index] |= DIRTY;
        if frame.index != 0 && self.frame_state(frame.index) & FILE != 0 {
            self.metadata_mut().refs[private.index] |= FILE;
        }
        // SAFETY: Both the checked loan and the pinned read-only frame
        // are disjoint from this exclusive new alias. Initialize every byte
        // before installing the user translation.
        let src = contents.map_or_else(|| self.alias(frame) as *const u8, |page| page.as_ptr());
        unsafe { crate::usercopy::fragment(src, self.alias(private) as *mut u8, PAGE as usize) };
        self.install(self.current, va, private)?;
        self.release(frame);
        Ok(private)
    }
}

impl Vm {
    /// Return the first contiguous dirty run within one loan, encoded
    /// as byte skip (high half) and transfer length (low half). The VM
    /// stays stopped until the caller acknowledges successful file I/O.
    pub fn writeback(&self, va: u64, dst: &mut [u8]) -> Result<u64, i64> {
        let end = range(va, dst.len() as u64)?;
        // Keep every writable alias sealed across the snapshot, synchronous
        // file I/O and dirty-bit acknowledgment in this service operation.
        crate::resident::parallel::quiesce();
        let mut lo = end;
        let mut hi = end;
        for addr in (va..end).step_by(PAGE as usize) {
            let frame = self.frame(addr)?;
            if !self.shared(frame.index) {
                return Err(-14);
            }
            if self.frame_state(frame.index) & DIRTY != 0 {
                if lo == end {
                    lo = addr
                }
            } else if lo != end {
                hi = addr;
                break;
            }
        }
        if lo == end {
            return Ok(0);
        }
        let bytes = hi - lo;
        self.read(lo, &mut dst[..bytes as usize], true)?;
        Ok(((lo - va) << 32) | bytes)
    }

    /// Re-arm dirty faults on exclusive pages. A different alias can
    /// still be writable, so keep multiply mapped frames dirty until
    /// the last alias has released its reference.
    pub fn written(&mut self, va: u64, bytes: u64) -> Result<(), i64> {
        let end = range(va, bytes)?;
        self.edit_root(self.current);
        for addr in (va..end).step_by(PAGE as usize) {
            let frame = self.frame(addr)?;
            if !self.shared(frame.index) {
                return Err(-14);
            }
            if self.refs(frame.index) == 1 {
                self.metadata_mut().refs[frame.index] &= !DIRTY;
                self.change(addr, frame, frame.perm)?;
            }
        }
        Ok(())
    }

    /// MADV_DONTNEED drops private anonymous data, including forked CoW
    /// pages. File-backed mappings cannot be replaced with anonymous zeros.
    pub fn discard(&mut self, va: u64, bytes: u64) -> Result<(), i64> {
        self.protection(va, bytes)?;
        let end = range(va, bytes)?;
        self.edit_root(self.current);
        let mut addr = va;
        while addr < end {
            let (value, next) = self.tables.lookup(self.current, addr)?;
            let old = self.decode(value)?;
            if old.index != 0 && self.frame_state(old.index) & (SHARED | FILE) == 0 {
                self.install(
                    self.current,
                    addr,
                    Frame {
                        index: 0,
                        perm: old.perm,
                        cow: old.perm & WRITE != 0,
                        tag: false,
                    },
                )?;
                self.release(old);
            }
            addr = next;
        }
        Ok(())
    }
}
