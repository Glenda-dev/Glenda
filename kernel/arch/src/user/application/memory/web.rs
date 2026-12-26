//! Only the private data of a stopped, approved Unix image can acquire
//! aliases to the application device. Keep the mapping authority local:
//! the serialized range list contains no frame numbers or kernel pointers.
use super::*;
use crate::startup::fabric::Window;

pub(in super::super) const CAPACITY: usize = 128;
const BASE: u64 = 0xffff_fffe_5000_0000;
const BYTES: u64 = glenda_module::assembly::fabric::APP;
pub(in super::super) type Region = [u64; 6]; // pid, address, bytes, rights, backing offset, shared
struct Aliases {
    used: usize,
    items: [[u64; 3]; CAPACITY],
}
static ALIASES: [Mutex<Aliases>; 2] = [const {
    Mutex::new(Aliases {
        used: 0,
        items: [[0; 3]; CAPACITY],
    })
}; 2];

pub(super) fn alias(pid: u8, va: u64, len: u64) -> Option<u64> {
    let end = va.checked_add(len)?;
    let a = ALIASES.get(usize::from(pid.checked_sub(2)?))?.lock();
    a.items[..a.used]
        .iter()
        .find_map(|&[at, n, off]| (at <= va && end <= at + n).then(|| BASE + off + (va - at)))
}

impl Address {
    /// Build a canonical list of coalesced extents. The executable, GNA,
    /// GUB, IPC rings and unmapped gaps stay local. Zero-access mappings
    /// reserve their address on arrival and never become BAR grants.
    pub(in super::super) fn web_regions(
        &self,
        pid: u64,
        out: &mut [Region],
        count: &mut usize,
        next: &mut u64,
    ) -> Result<()> {
        let start = *count;
        let mut last_pa = 0;
        for (i, &p) in self.rights.iter().enumerate() {
            let va = i as u64 * PAGE;
            if p == 0 || va < 0x400000 || p & IMMUTABLE != 0 {
                continue;
            }
            if p & (DEVICE | 4) != 0
                || p & PRESENT == 0
                || !matches!(p & 7, 0 | 1 | 3)
                || p & 7 == 0 && va < MAP_BASE
            {
                return Err("unsupported web page");
            }
            let flags = u64::from(p & 7);
            let shared = u64::from(p & SHARED != 0);
            let pa = self.alias(va);
            if *count > start {
                let r = &mut out[*count - 1];
                if r[1] + r[2] == va && r[3] == flags && r[5] == shared && pa == last_pa + PAGE {
                    r[2] += PAGE;
                    last_pa = pa;
                    continue;
                }
            }
            *out.get_mut(*count).ok_or("web region limit")? = [pid, va, PAGE, flags, 0, shared];
            last_pa = pa;
            *count += 1;
        }
        // Nginx forks before its pool starts. Only deliberately shared
        // anonymous mappings which still name exactly the same physical
        // pages at the same VAs can alias the worker in the parent.
        for i in start..*count {
            let [_, va, n, flags, _, shared] = out[i];
            if flags == 0 {
                continue;
            }
            if shared != 0
                && pid == 2
                && let Some(r) = out[..start]
                    .iter()
                    .find(|r| r[5] == 1 && r[1..4] == [va, n, flags])
            {
                let worker = process::task(3);
                let other = &worker.as_ref().ok_or("absent fork")?.address;
                if other.alias(va) != self.alias(va)
                    || other.alias(va + n - 1) != self.alias(va + n - 1)
                {
                    return Err("web shared fork mismatch");
                }
                out[i][4] = r[4];
                continue;
            }
            out[i][4] = *next;
            *next = next
                .checked_add(n)
                .filter(|v| *v <= BYTES)
                .ok_or("web backing exhausted")?;
        }
        Ok(())
    }

    /// Compare the peer plan with the independently loaded ELF. Extra
    /// anonymous regions are confined to mmap space. RELRO may remove W,
    /// never add it to an immutable mapping.
    pub(in super::super) fn check_web(&self, pid: u64, regions: &[Region]) -> Result<()> {
        for &[_, va, len, flags, _, shared] in regions.iter().filter(|r| r[0] == pid) {
            if va < 0x400000
                || va.checked_add(len).is_none_or(|x| x > LIMIT)
                || (shared != 0 || flags == 0) && va < MAP_BASE
            {
                return Err("web range address");
            }
            for at in (va..va + len).step_by(PAGE as usize) {
                let p = self.rights[(at / PAGE) as usize];
                if if at < MAP_BASE {
                    p != PRESENT | 3
                } else {
                    p != 0
                } {
                    return Err("web range overlaps local mapping");
                }
            }
        }
        let mut ranges = regions
            .iter()
            .filter(|r| r[0] == pid && r[3] != 0)
            .peekable();
        for (i, &p) in self.rights.iter().enumerate() {
            let va = i as u64 * PAGE;
            if p & 2 == 0 || va < 0x400000 {
                continue;
            }
            while ranges.peek().is_some_and(|r| r[1] + r[2] <= va) {
                ranges.next();
            }
            if ranges.peek().is_none_or(|r| va < r[1]) {
                return Err("web incomplete image");
            }
        }
        Ok(())
    }

    pub(in super::super) fn reserve_web(&mut self, pid: u64, regions: &[Region]) -> Result<()> {
        for &[_, va, n, _, _, _] in regions.iter().filter(|r| r[0] == pid && r[3] == 0) {
            self.install(va, n, ANONYMOUS)?;
        }
        Ok(())
    }

    pub(in super::super) fn web_join(
        &mut self,
        range: Region,
        w: Window,
        first: bool,
    ) -> Result<()> {
        self.web_install(range, w, first, true)
    }

    /// Allocate the page-table paths only. A prepared extent is absent
    /// from both the application's root and the supervisor alias ledger.
    pub(in super::super) fn web_prepare(&mut self, range: Region, w: Window) -> Result<()> {
        self.web_install(range, w, true, false)
    }

    fn web_install(&mut self, range: Region, w: Window, first: bool, publish: bool) -> Result<()> {
        let [pid, va, n, f, off, _] = range;
        if !matches!(pid, 2 | 3)
            || self.web_pid != 0 && u64::from(self.web_pid) != pid
            || va < 0x400000
            || n == 0
            || w.bytes != n
            || va.checked_add(n).is_none_or(|x| x > LIMIT)
            || off.checked_add(n).is_none_or(|x| x > BYTES)
            || (va | off | n | w.pa) % PAGE != 0
            || !matches!(f, 1 | 3)
        {
            return Err("invalid web join");
        }
        let mut a = ALIASES[(pid - 2) as usize].lock();
        if a.used == CAPACITY
            || a.items[..a.used]
                .iter()
                .any(|&[v, s, _]| v < va + n && va < v + s)
        {
            return Err("duplicate web join");
        }
        let mut t = tables();
        let root = t.root;
        machine::retire_user(root, t.low);
        // Prepare every table before replacing the first PTE. After this
        // check all set_leaf calls refer to allocated, stable table slots.
        for delta in (0..n).step_by(PAGE as usize) {
            let at = va + delta;
            let p = self.rights[(at / PAGE) as usize];
            if p & (DEVICE | IMMUTABLE | 4) != 0
                || p == 0 && at < MAP_BASE
                || p != 0 && p & f as u8 != f as u8
            {
                return Err("web leaf permissions");
            }
            t.prepare(self.root, at, false, 0)
                .map_err(|_| "web user tables")?;
            if first {
                let alias = BASE + off + delta;
                t.prepare(root, alias, false, 0)
                    .map_err(|_| "web supervisor tables")?;
                if t.lookup(root, alias).map_err(|_| "web alias walk")?.0 != 0 {
                    return Err("web alias occupied");
                }
            }
        }
        if !publish {
            return Ok(());
        }
        for delta in (0..n).step_by(PAGE as usize) {
            let at = va + delta;
            if first {
                let alias = BASE + off + delta;
                t.set_leaf(root, alias, machine::leaf(w.pa + delta, f as u32, 0, false))
                    .unwrap_or_else(|_| fail("web supervisor alias"));
                machine::invalidate_alias(alias);
            }
            t.set_leaf(self.root, at, 0)
                .unwrap_or_else(|_| fail("web break"));
            machine::invalidate_alias(at);
            t.set_leaf(
                self.root,
                at,
                machine::leaf(w.pa + delta, USER | f as u32, 0, false),
            )
            .unwrap_or_else(|_| fail("web join"));
            self.rights[(at / PAGE) as usize] = PRESENT | DEVICE | f as u8;
        }
        let i = a.used;
        a.items[i] = [va, n, off];
        a.used += 1;
        self.web_pid = pid as u8;
        Ok(())
    }
}

impl Address {
    /// Revoke one complete private extension. Original fork aliases and
    /// partial ranges have a different lifetime and are never accepted.
    /// The caller retains the fabric grant until both CPUs acknowledged.
    pub(in super::super) fn web_seal(&mut self, range: Region, w: Window) -> Result<()> {
        let [pid, va, n, flags, off, shared] = range;
        if pid != 3
            || self.web_pid != 3
            || flags != 3
            || shared != 0
            || w.bytes != n
            || va < MAP_BASE
            || n == 0
            || (va | n | off) % PAGE != 0
            || va.checked_add(n).is_none_or(|v| v > LIMIT)
            || off.checked_add(n).is_none_or(|v| v > BYTES)
        {
            return Err("web seal range");
        }
        let mut a = ALIASES[1].lock();
        let i = a.items[..a.used]
            .iter()
            .position(|r| *r == [va, n, off])
            .ok_or("stale web extent")?;
        let pages = &mut self.rights[(va / PAGE) as usize..((va + n) / PAGE) as usize];
        if pages.iter().any(|&p| p != PRESENT | DEVICE | 3) {
            return Err("web seal rights");
        }
        let mut t = tables();
        let root = t.root;
        machine::retire_user(root, t.low);
        for delta in (0..n).step_by(PAGE as usize) {
            let at = va + delta;
            let alias = BASE + off + delta;
            if t.lookup(self.root, at).map_err(|_| "web user leaf")?.0 == 0
                || t.lookup(root, alias).map_err(|_| "web alias leaf")?.0 == 0
            {
                return Err("absent web leaf");
            }
        }
        for delta in (0..n).step_by(PAGE as usize) {
            let at = va + delta;
            let alias = BASE + off + delta;
            t.set_leaf(self.root, at, 0)
                .unwrap_or_else(|_| fail("web unmap"));
            t.set_leaf(root, alias, 0)
                .unwrap_or_else(|_| fail("web alias unmap"));
            machine::invalidate_alias(at);
            machine::invalidate_alias(alias);
        }
        pages.fill(0);
        self.low = self.low.min(va);
        a.used -= 1;
        let last = a.used;
        a.items.swap(i, last);
        a.items[last] = [0; 3];
        Ok(())
    }
}

/// The caller has destroyed both user roots and all local windows. Remove
/// each supervisor alias before the containing 0106 release, including
/// extents which used to be shared by the two address spaces.
pub(in super::super) fn detach() {
    let mut t = tables();
    let root = t.root;
    machine::retire_user(root, t.low);
    for slot in &ALIASES {
        let mut a = slot.lock();
        for &[_, n, off] in &a.items[..a.used] {
            for at in (BASE + off..BASE + off + n).step_by(PAGE as usize) {
                t.set_leaf(root, at, 0)
                    .unwrap_or_else(|_| fail("web alias retirement"));
                machine::invalidate_alias(at);
            }
        }
        a.used = 0;
    }
    machine::activate(root, t.low);
}

impl Address {
    pub(in super::super) fn check_vacant(&self, va: u64, n: u64) -> Result<()> {
        if va < MAP_BASE
            || va.checked_add(n).is_none_or(|end| end > LIMIT)
            || n == 0
            || (va | n) % PAGE != 0
            || self.rights[(va / PAGE) as usize..((va + n) / PAGE) as usize]
                .iter()
                .any(|r| *r != 0)
        {
            return Err("occupied growth extent");
        }
        Ok(())
    }
}
