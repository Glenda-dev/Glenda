//! Private address space for a stopped native process. A page ledger tracks
//! the checked backing offset and permissions independently of ISA PTE bits.
use super::*;
pub(super) mod web;
use glenda_module::program::Program;

const LIMIT: u64 = 256 << 20;
const PRESENT: u8 = 8;
const IMMUTABLE: u8 = 16;
const ANONYMOUS: u8 = 32;
const SHARED: u8 = 64;
const DEVICE: u8 = 128;
const SHARES: usize = 32;

struct Arena {
    ram: Ram,
    free: [Option<Backing>; 16],
    objects: [Record; SHARES],
}
#[derive(Clone, Copy)]
struct Record {
    pa: u64,
    len: u64,
    refs: u64,
}
impl Record {
    const EMPTY: Self = Self {
        pa: 0,
        len: 0,
        refs: 0,
    };
}

#[derive(Clone, Copy)]
struct Shared {
    va: u64,
    pa: u64,
    len: u64,
    id: usize,
}

struct Backing {
    pa: u64,
    split: u128,
    rights: &'static mut [u8],
}

static TABLES: Once<Mutex<Tables>> = Once::new();
static ARENA: Once<Mutex<Arena>> = Once::new();

pub fn initialize(tables: Tables, ram: Ram) {
    TABLES.call_once(|| Mutex::new(tables));
    ARENA.call_once(|| {
        Mutex::new(Arena {
            ram,
            free: [const { None }; 16],
            objects: [Record::EMPTY; SHARES],
        })
    });
}

fn tables() -> MutexGuard<'static, Tables> {
    TABLES.get().unwrap().lock()
}
fn arena() -> MutexGuard<'static, Arena> {
    ARENA.get().unwrap().lock()
}

// Direct-map splits and immutable backing reuse are visible through the
// common supervisor root. A CPU may have slept across several such edits.
// It must invalidate its high aliases before any further service access.
static ALIASES: AtomicU64 = AtomicU64::new(0);
fn change_aliases() {
    crate::smp::native::drain();
    if ALIASES.fetch_add(1, Ordering::Release) == u64::MAX {
        fail("Native alias generation overflow")
    }
}
pub(super) fn fresh(seen: u64) -> bool {
    ALIASES.load(Ordering::Acquire) == seen
}
pub(super) fn refresh(seen: &mut u64) {
    let generation = ALIASES.load(Ordering::Acquire);
    if *seen != generation {
        let t = tables();
        machine::activate(t.root, t.low);
        *seen = generation;
    }
}

pub fn detach() {
    let t = tables();
    machine::retire_user(t.root, t.low);
}

pub(super) struct Address {
    pub root: u64,
    pa: u64,
    rights: &'static mut [u8],
    // Lowest possible unmapped anonymous page. The ledger, not this hint,
    // decides whether an address can be allocated.
    low: u64,
    split: u128,
    shared: [Option<Shared>; SHARES],
    web_pid: u8,
}

impl Address {
    pub fn new() -> Result<Self> {
        let mut pool = arena();
        let Backing { pa, rights, split } =
            if let Some(old) = pool.free.iter_mut().find_map(Option::take) {
                old
            } else {
                let size = LIMIT / PAGE;
                let ledger = pool.ram.take(size, PAGE)?;
                let pa = pool.ram.reserve(LIMIT, BIG)?;
                // SAFETY: The ledger belongs to this backing until retirement.
                let rights = unsafe {
                    core::slice::from_raw_parts_mut(
                        (machine::DIRECT + ledger) as *mut u8,
                        size as usize,
                    )
                };
                Backing {
                    pa,
                    rights,
                    split: 0,
                }
            };
        let root = tables().private_root()?;
        Ok(Self {
            root,
            pa,
            rights,
            low: MAP_BASE,
            split,
            shared: [None; SHARES],
            web_pid: 0,
        })
    }

    pub fn alias(&self, va: u64) -> u64 {
        if self.web_pid != 0 && va < LIMIT && self.rights[(va / PAGE) as usize] & DEVICE != 0 {
            return web::alias(self.web_pid, va, 1).unwrap_or_else(|| fail("missing web alias"));
        }
        if va < LIMIT && self.rights[(va / PAGE) as usize] & SHARED != 0 {
            if let Some(range) = self
                .shared
                .iter()
                .flatten()
                .find(|s| s.va <= va && va < s.va + s.len)
            {
                return machine::DIRECT + range.pa + (va - range.va);
            }
            fail("native shared backing");
        }
        machine::DIRECT + self.pa + va
    }

    fn map_page(&mut self, at: u64, flags: u8) -> Result<()> {
        self.rights[(at / PAGE) as usize] = PRESENT | flags;
        let pa = self.alias(at) - machine::DIRECT;
        let mut t = tables();
        if flags & 7 != 0 {
            t.map(self.root, at, pa, PAGE, USER | u32::from(flags & 7), 0)
        } else {
            t.prepare(self.root, at, false, 0)
                .map_err(|_| "user page tables")
        }
    }

    pub fn install(&mut self, va: u64, len: u64, flags: u8) -> Result<()> {
        let end = va
            .checked_add(len)
            .filter(|e| *e <= LIMIT)
            .ok_or("user extent")?;
        if va == 0
            || len == 0
            || (va | len) % PAGE != 0
            || flags & 6 == 6
            || self.rights[(va / PAGE) as usize..(end / PAGE) as usize]
                .iter()
                .any(|&p| p != 0)
        {
            return Err("overlapping user mappings");
        }
        // Only kernel metadata protected by the service gate has been
        // examined. Drain before touching backing bytes or translations.
        crate::smp::native::drain();
        if flags & SHARED == 0 {
            // SAFETY: All pages are owned and detached, including when
            // this extent is reused after a prior address-space retirement.
            unsafe {
                core::ptr::write_bytes(self.alias(va) as *mut u8, 0, len as usize);
            }
        }
        for at in (va..end).step_by(PAGE as usize) {
            self.map_page(at, flags)?;
        }
        Ok(())
    }

    /// Map only the assigned RNIC into the stopped first process. It has
    /// no ordinary RAM alias, cannot be passed as a user loan, inherited,
    /// made executable, or recycled by the anonymous mapping allocator.
    pub fn install_rnic(&mut self, node: u64) -> Result<()> {
        let window = crate::startup::fabric::rnic(node)?;
        if window.bytes != BIG
            || window.pa % PAGE != 0
            || window.child_oid != 0
            || RNIC + BIG > MAP_BASE
        {
            return Err("invalid RNIC grant");
        }
        let pages = &mut self.rights[(RNIC / PAGE) as usize..((RNIC + BIG) / PAGE) as usize];
        if pages.iter().any(|&v| v != 0) {
            return Err("overlapping RNIC mapping");
        }
        let mut t = tables();
        for (i, page) in pages.iter_mut().enumerate() {
            let offset = i as u64 * PAGE;
            t.map(
                self.root,
                RNIC + offset,
                window.pa + offset,
                PAGE,
                USER | 3,
                0,
            )?;
            *page = PRESENT | DEVICE;
        }
        Ok(())
    }

    pub fn image(&mut self, img: &Program<'_>, start: u64, end: u64, linker: bool) -> Result<()> {
        for s in &img.loads {
            let va = s.va / PAGE * PAGE;
            let tail = (s.va + s.bytes).next_multiple_of(PAGE);
            if va < start || tail > end {
                return Err("native ELF address policy");
            }
            let flags = s.rights as u8 | if s.rights & 2 == 0 { IMMUTABLE } else { 0 };
            self.install(va, tail - va, flags)?;
            // SAFETY: The entire segment has just been exclusively reserved
            // and its zeroed writable staging alias is still in place.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    s.data.as_ptr(),
                    self.alias(s.va) as *mut u8,
                    s.data.len(),
                );
            }
            if flags & 4 != 0 {
                machine::publish_code(self.alias(va), tail - va);
            }
        }
        if linker {
            img.relatives(|addr, value| {
                // SAFETY: The ELF parser checked an aligned 64-bit destination
                // wholly inside a writable segment of the stopped image.
                unsafe {
                    (self.alias(addr) as *mut u64).write(value);
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Retire writable aliases of text, constants and GNA1 before the first
    /// user continuation. RX remains writable only through the core's alias.
    pub fn seal(&mut self, from: u64, to: u64) -> Result<()> {
        change_aliases();
        if from % BIG != 0 || to % BIG != 0 || from > to || to > LIMIT {
            return Err("seal bounds");
        }
        let mut t = tables();
        let kernel = t.root;
        for base in (from..to).step_by(BIG as usize) {
            let pages = &self.rights[(base / PAGE) as usize..((base + BIG) / PAGE) as usize];
            if !pages.iter().any(|f| f & IMMUTABLE != 0) {
                continue;
            }
            let bit = 1u128 << (base / BIG);
            let split = self.split & bit != 0;
            if !split {
                t.withdraw_ram(self.pa + base)?;
                self.split |= bit;
            }
            for (i, f) in pages.iter().enumerate() {
                let off = base + i as u64 * PAGE;
                let flags = if f & IMMUTABLE != 0 { 1 } else { 3 };
                let va = machine::DIRECT + self.pa + off;
                if split {
                    if flags == 1 {
                        seal_leaf(&mut t, va, self.pa + off, flags)?;
                    }
                } else {
                    t.map(kernel, va, self.pa + off, PAGE, flags, 0)?;
                }
            }
        }
        machine::activate(t.root, t.low);
        Ok(())
    }

    pub(super) fn private_word(&self, va: u64) -> bool {
        va.is_multiple_of(4)
            && self.permits(va, 4, 3)
            && self.rights[(va / PAGE) as usize] & (DEVICE | SHARED | ANONYMOUS) == ANONYMOUS
    }

    pub fn permits(&self, va: u64, n: u64, access: u8) -> bool {
        if n == 0 {
            return va <= LIMIT;
        }
        let Some(end) = va.checked_add(n).filter(|e| *e <= LIMIT) else {
            return false;
        };
        let pages = &self.rights[(va / PAGE) as usize..end.div_ceil(PAGE) as usize];
        pages.iter().all(|p| p & access == access)
            && (!pages.iter().any(|p| p & DEVICE != 0)
                || self.web_pid != 0 && web::alias(self.web_pid, va, n).is_some())
            && (!pages.iter().any(|p| p & SHARED != 0)
                || self
                    .shared
                    .iter()
                    .flatten()
                    .any(|s| s.va <= va && end <= s.va + s.len))
    }

    pub fn write_page(&mut self, va: u64, flags: u8) -> Result<&mut [u8]> {
        self.install(va, PAGE, flags)?;
        // SAFETY: A dedicated, zeroed user page before publication. No other
        // writer can access this address while we own the process.
        Ok(unsafe { core::slice::from_raw_parts_mut(self.alias(va) as *mut u8, PAGE as usize) })
    }

    pub fn frozen_page(&mut self, va: u64) -> Result<&mut [u8]> {
        self.write_page(va, 1 | IMMUTABLE)
    }

    /// Replace a departed thread's private window at a trap boundary.
    /// There are no runnable users on this CPU while the old GUB is
    /// temporarily writable through the supervisor alias.
    pub fn renew_window(&mut self, rx: u64, boot: &BootInfo<'_>, binding: [u64; 8]) -> Result<()> {
        change_aliases();
        let tx = rx + 4 * PAGE;
        let bind = rx + 8 * PAGE;
        if rx % PAGE != 0
            || bind >= LIMIT
            || self.rights[(rx / PAGE) as usize] != PRESENT | 1
            || self.rights[(tx / PAGE) as usize] != PRESENT | 3
            || self.rights[(bind / PAGE) as usize] != PRESENT | IMMUTABLE | 1
        {
            return Err("thread window ownership");
        }
        let mut t = tables();
        let addr = self.alias(bind);
        let split = self.split & (1u128 << (bind / BIG)) != 0;
        if split {
            seal_leaf(&mut t, addr, self.pa + bind, 3)?;
        }
        // SAFETY: The three single-page slots were exclusively reserved
        // by launch::window. Both old endpoints have been stopped.
        let page = unsafe {
            core::ptr::write_bytes(self.alias(tx) as *mut u8, 0, PAGE as usize);
            (addr as *mut [u64; 8]).write(binding);
            core::slice::from_raw_parts_mut(self.alias(rx) as *mut u8, PAGE as usize)
        };
        if split {
            seal_leaf(&mut t, addr, self.pa + bind, 1)?;
        }
        boot.initialize_user_rx(page, tx, rx, UserRole::Sender)
            .map_err(|_| "thread window")?;
        page[24..32].copy_from_slice(&binding[6].to_le_bytes());
        Ok(())
    }

    fn vacancy(&self, size: u64, shared: bool) -> Option<u64> {
        let last = LIMIT.checked_sub(size)?;
        let mut base = self.low;
        while base <= last {
            let end = base + size;
            let pages = &self.rights[(base / PAGE) as usize..(end / PAGE) as usize];
            // A PROT_NONE mapping (in particular a stack guard) still owns
            // its VA. Only a completed unmap sets the entire byte to zero.
            if let Some(n) = pages.iter().position(|&p| p != 0) {
                base += (n as u64 + 1) * PAGE;
                continue;
            }
            // An old shared record can straddle a partially unmapped hole.
            // A second shared record there would make alias() ambiguous.
            if shared
                && let Some(r) = self
                    .shared
                    .iter()
                    .flatten()
                    .find(|s| s.va < end && s.va + s.len > base)
            {
                base = r.va + r.len;
                continue;
            }
            return Some(base);
        }
        None
    }

    pub fn mmap(&mut self, len: u64, prot: u64, flags: u64) -> u64 {
        let Some(size) = len.checked_next_multiple_of(PAGE) else {
            return errno(12);
        };
        if size == 0 || prot & !3 != 0 {
            return errno(22);
        }
        let shared = flags & 3 == 1;
        let Some(base) = self.vacancy(size, shared) else {
            return errno(12);
        };
        if shared && self.share(base, size).is_err() {
            return errno(12);
        }
        let attributes = ANONYMOUS
            | if shared { SHARED } else { 0 }
            | if prot == 0 { 0 } else { prot as u8 | 1 };
        if self.install(base, size, attributes).is_err() {
            return errno(12);
        }
        // On LoongArch an earlier access to the even page may have loaded
        // an invalid odd half into the same TLB entry. Retire the pair
        // after publishing this range, before resuming the caller.
        #[cfg(target_arch = "loongarch64")]
        machine::invalidate_alias(base);
        if base == self.low {
            self.low = base + size;
        }
        base
    }

    pub fn edit(&mut self, va: u64, len: u64, prot: Option<u64>) -> u64 {
        let Some(end) = va
            .checked_add(len)
            .and_then(|v| v.checked_next_multiple_of(PAGE))
            .filter(|e| *e <= LIMIT)
        else {
            return errno(22);
        };
        if va % PAGE != 0 || len == 0 || prot.is_some_and(|p| p & !3 != 0) {
            return errno(22);
        }
        if prot.unwrap_or(0) & 2 == 0 && threads::pinned(va, end) {
            return errno(16);
        }
        let pages = &self.rights[(va / PAGE) as usize..(end / PAGE) as usize];
        if pages.iter().any(|p| {
            p & PRESENT == 0
                || p & (IMMUTABLE | DEVICE) != 0
                || (p & ANONYMOUS == 0 && (va < 0x400000 || end > 0x03400000 || prot.is_none()))
        }) {
            return errno(13);
        }
        // Only kernel metadata protected by the service gate has been
        // examined. Drain before touching backing bytes or translations.
        crate::smp::native::drain();
        for addr in (va..end).step_by(PAGE as usize) {
            let attrs = self.rights[(addr / PAGE) as usize] & !7;
            let perm = prot.map_or(0, |p| if p == 0 { 0 } else { p as u8 | 1 });
            if self.replace(addr, attrs | perm).is_err() {
                return errno(14);
            }
            if prot.is_none() {
                self.rights[(addr / PAGE) as usize] = 0;
            }
        }
        if prot.is_none() {
            self.release_unmapped();
            self.low = self.low.min(va);
        }
        0
    }
    fn replace(&mut self, va: u64, flags: u8) -> Result<()> {
        let mut t = tables();
        t.set_leaf(self.root, va, 0)
            .map_err(|_| "native PTE retirement")?;
        machine::invalidate_alias(va);
        self.rights[(va / PAGE) as usize] = PRESENT | flags;
        if flags & 7 != 0 {
            let pte = machine::leaf(
                self.alias(va) - machine::DIRECT,
                USER | u32::from(flags & 7),
                0,
                false,
            );
            t.set_leaf(self.root, va, pte)
                .map_err(|_| "native PTE install")?;
        }
        Ok(())
    }
    pub fn stage_object(&mut self, image: &Program<'_>, reset: bool) -> Result<()> {
        crate::smp::native::drain();
        for seg in &image.loads {
            let rights = if seg.rights == 3 { 3 } else { 1 | IMMUTABLE };
            let start = seg.va / PAGE * PAGE;
            let end = (seg.va + seg.bytes).next_multiple_of(PAGE);
            if reset && seg.rights == 3 {
                // SAFETY: Only writable data is reset. It is private,
                // detached from all users and backed by its original lease.
                unsafe {
                    core::ptr::write_bytes(self.alias(start) as *mut u8, 0, (end - start) as usize);
                    core::ptr::copy_nonoverlapping(
                        seg.data.as_ptr(),
                        self.alias(seg.va) as *mut u8,
                        seg.data.len(),
                    );
                }
            }
            for va in (start..end).step_by(PAGE as usize) {
                self.replace(va, rights)?;
            }
        }
        Ok(())
    }

    pub fn finish_object(&mut self, image: &Program<'_>, publish: bool) -> Result<()> {
        crate::smp::native::drain();
        for seg in &image.loads {
            if publish && seg.rights != 5 {
                continue;
            }
            let end = (seg.va + seg.bytes).next_multiple_of(PAGE);
            for va in (seg.va / PAGE * PAGE..end).step_by(PAGE as usize) {
                self.replace(va, if publish { 5 | IMMUTABLE } else { IMMUTABLE })?;
            }
        }
        Ok(())
    }
}

fn seal_leaf(t: &mut Tables, va: u64, pa: u64, flags: u32) -> Result<()> {
    t.set_leaf(t.root, va, 0)
        .map_err(|_| "native direct break")?;
    machine::invalidate_alias(va);
    t.set_leaf(t.root, va, machine::leaf(pa, flags, 0, false))
        .map_err(|_| "native direct publish")
}

impl Address {
    pub fn frozen_bytes(&mut self, va: u64, bytes: u64) -> Result<&mut [u8]> {
        self.install(va, bytes, 1 | IMMUTABLE)?;
        // SAFETY: Just reserved private pages, prior to sealing/publishing.
        Ok(unsafe { core::slice::from_raw_parts_mut(self.alias(va) as *mut u8, bytes as usize) })
    }

    fn share(&mut self, va: u64, len: u64) -> Result<()> {
        let slot = self
            .shared
            .iter_mut()
            .find(|s| s.is_none())
            .ok_or("shared map capacity")?;
        let mut pool = arena();
        let id = pool
            .objects
            .iter()
            .position(|r| r.refs == 0 && r.len >= len)
            .or_else(|| pool.objects.iter().position(|r| r.refs == 0))
            .ok_or("shared object capacity")?;
        let mut rec = pool.objects[id];
        if rec.len < len {
            rec.pa = pool.ram.reserve(len, PAGE)?;
            rec.len = len;
        }
        // SAFETY: The last mapping was retired before refs reached zero.
        unsafe {
            core::ptr::write_bytes((machine::DIRECT + rec.pa) as *mut u8, 0, len as usize);
        }
        rec.refs = 1;
        pool.objects[id] = rec;
        *slot = Some(Shared {
            va,
            pa: rec.pa,
            len,
            id,
        });
        Ok(())
    }

    fn release_unmapped(&mut self) {
        for s in &mut self.shared {
            if let Some(r) = *s
                && !self.rights[(r.va / PAGE) as usize..((r.va + r.len) / PAGE) as usize]
                    .iter()
                    .any(|p| p & SHARED != 0)
            {
                arena().objects[r.id].refs -= 1;
                *s = None;
            }
        }
    }

    /// The parent is stopped. Private data, including TLS and control
    /// pages, is copied. A shared map retains its original backing.
    pub fn fork(&self, binding: u64, child_id: u64, client: u64) -> Result<Self> {
        if self.rights.iter().any(|p| p & DEVICE != 0) {
            return Err("non-transferable device mapping");
        }
        // Only kernel metadata protected by the service gate has been
        // examined. Drain before touching backing bytes or translations.
        crate::smp::native::drain();
        let mut child = Self::new()?;
        child.low = self.low;
        child.shared = self.shared;
        for s in self.shared.iter().flatten() {
            arena().objects[s.id].refs += 1;
        }
        for (index, &flags) in self.rights.iter().enumerate() {
            if flags & PRESENT == 0 {
                continue;
            }
            let va = index as u64 * PAGE;
            if flags & SHARED == 0 {
                // SAFETY: Each source page has a supervisor read alias.
                // New backing is exclusively owned by this stopped child.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        self.alias(va) as *const u8,
                        child.alias(va) as *mut u8,
                        PAGE as usize,
                    );
                }
                if flags & 4 != 0 {
                    machine::publish_code(child.alias(va), PAGE);
                }
            }
            child.map_page(va, flags)?;
        }
        if binding % PAGE != 0 || !child.permits(binding, 64, 1) || !child.permits(GNA, 64, 1) {
            return Err("fork binding");
        }
        // SAFETY: A private boot-issued GUB1 page before its new read-only
        // aliases are sealed. Preserve the VA used by the copied pthread.
        unsafe {
            (child.alias(binding + 16) as *mut u64).write(child_id);
            (child.alias(GNA + 8) as *mut u64).write(client);
        }
        child.seal(0, 0x3400000)?;
        Ok(child)
    }
}

impl Drop for Address {
    fn drop(&mut self) {
        change_aliases();
        let mut t = tables();
        machine::retire_user(t.root, t.low);
        for (i, &flags) in self.rights.iter().enumerate() {
            if flags & PRESENT == 0 {
                continue;
            }
            let va = i as u64 * PAGE;
            if t.set_leaf(self.root, va, 0).is_err() {
                fail("native retirement");
            }
        }
        t.prune(self.root, machine::TOP, 0, LIMIT)
            .unwrap_or_else(|_| fail("native page retirement"));
        t.recycle_root(self.root)
            .unwrap_or_else(|_| fail("native root retirement"));
        // No user translation can reach this backing now. Restore only the
        // split supervisor aliases that had immutable backing pages.
        for (i, &flags) in self.rights.iter().enumerate() {
            let pa = self.pa + i as u64 * PAGE;
            if flags & IMMUTABLE != 0 && self.split & (1u128 << (i / 512)) != 0 {
                seal_leaf(&mut t, machine::DIRECT + pa, pa, 3).unwrap_or_else(|e| fail(e));
            }
        }
        machine::activate(t.root, t.low);
        drop(t);
        self.rights.fill(0);
        self.release_unmapped();
        let mut pool = arena();
        if let Some(free) = pool.free.iter_mut().find(|p| p.is_none()) {
            *free = Some(Backing {
                pa: self.pa,
                split: self.split,
                rights: core::mem::take(&mut self.rights),
            });
        }
    }
}

impl Address {
    /// Derive transfer ranges from the stopped task's ledger. The IPC
    /// window is deliberately local. No supervisor mapping or MMIO entry
    /// can be supplied by the controller, even within the user VA limit.
    pub(super) fn regions(&self, out: &mut [[u64; 4]]) -> Result<usize> {
        let mut n = 0;
        for (i, &p) in self.rights.iter().enumerate() {
            let at = i as u64 * PAGE;
            // Only the immutable image and local launch records may be
            // reconstructed by the static target. An anonymous mapping can
            // still own data after mprotect removes its write permission.
            if p & SHARED != 0 {
                return Err("external migration participant");
            }
            if p & (ANONYMOUS | DEVICE) != 0 {
                return Err("unreconstructible migration page");
            }
            if p & 2 == 0 || at == RX + 4 * PAGE {
                continue;
            }
            if p != PRESENT | 3 {
                return Err("unsupported migration page");
            }
            if n > 0 && out[n - 1][0] + out[n - 1][1] == at {
                out[n - 1][1] += PAGE;
                continue;
            }
            *out.get_mut(n).ok_or("migration region limit")? = [at, PAGE, 3, at];
            n += 1;
        }
        Ok(n)
    }

    /// Transfer a stopped root to a previously granted device extent.
    /// DEVICE also excludes these pages from every generic kernel copy
    /// path. The controller must restore its own root before user return.
    pub(super) fn join(&mut self, va: u64, window: &crate::startup::fabric::Window) -> Result<()> {
        let bytes = window.bytes;
        if bytes == 0 || (va | bytes | window.pa) % PAGE != 0 || !self.permits(va, bytes, 3) {
            return Err("invalid migration binding");
        }
        // Only kernel metadata protected by the service gate has been
        // examined. Drain before touching backing bytes or translations.
        crate::smp::native::drain();
        let mut t = tables();
        machine::retire_user(t.root, t.low);
        for off in (0..bytes).step_by(PAGE as usize) {
            let at = va + off;
            // A missing leaf after successful validation is an internal
            // error. Never release a grant under a partially installed PTE.
            t.set_leaf(self.root, at, 0)
                .unwrap_or_else(|_| fail("migration detach"));
            machine::invalidate_alias(at);
            t.set_leaf(
                self.root,
                at,
                machine::leaf(window.pa + off, USER | 3, 0, false),
            )
            .unwrap_or_else(|_| fail("migration attach"));
            self.rights[(at / PAGE) as usize] = PRESENT | DEVICE;
        }
        Ok(())
    }
}
