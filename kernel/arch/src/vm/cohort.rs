//! A single Linux worker cohort. Only data PTEs can name external memory.
//! RX and immutable pages are copied into ordinary private frames, with
//! their contents authenticated by the Portal manifest before execution.
//! All Linux threads are stopped while the owner changes the layout.
use super::*;
use crate::startup::fabric::{self, Permit, Window};
use glenda_module::assembly::fabric::FilePermit;
use sha2::{Digest, Sha256};
type Check<T> = Result<T, &'static str>;
const DATA: u64 = 8;
const SLOT: u64 = 1 << 48;
const MAX: usize = 32768;

pub(super) struct Cohort {
    window: Option<Window>,
    live: [u64; MAX / 64],
    root: u64,
    dirty: bool,
    cursor: u64,
    page: u64,
    digest: Sha256,
    copied: u64,
}
impl Cohort {
    pub(super) fn new() -> Self {
        Self {
            window: None,
            live: [0; MAX / 64],
            root: 0,
            dirty: false,
            cursor: 0,
            page: 0,
            digest: Sha256::new(),
            copied: 0,
        }
    }
    pub(super) fn live_worker(&self, root: u64) -> bool {
        self.root != 0 && self.root == root
    }
    pub(super) fn active(&self, i: usize) -> bool {
        self.window.is_some() && i < MAX && self.live[i / 64] >> (i % 64) & 1 != 0
    }
    pub(super) fn forget(&mut self, i: usize) {
        if self.active(i) {
            self.live[i / 64] &= !(1 << (i % 64));
        }
    }
    pub(super) fn changed(&mut self, root: u64) {
        if self.root != 0 && self.root == root {
            self.dirty = true
        }
    }
    pub(super) fn offset(&self, pa: u64) -> Option<u64> {
        let win = self.window.as_ref()?;
        let off = pa.checked_sub(win.pa)?;
        (off < win.bytes && self.active((off / PAGE) as usize)).then_some(off)
    }
    pub(super) fn address(&self, i: usize) -> Option<u64> {
        if !self.active(i) {
            return None;
        }
        Some(self.window?.pa + (i as u64) * PAGE)
    }
    pub(super) fn copy(
        &self,
        i: usize,
        off: u64,
        n: usize,
        write: bool,
        f: impl FnOnce(*mut u8),
    ) -> Result<bool, i64> {
        if !self.active(i) {
            return Ok(false);
        }
        fabric::with_range(
            self.window.as_ref().ok_or(-14)?,
            i as u64 * PAGE + off,
            n as u64,
            write,
            f,
        )
        .map_err(|_| -14)?;
        Ok(true)
    }
    fn bind(&mut self, file: &FilePermit) -> Check<Window> {
        if let Some(w) = self.window {
            return Ok(w);
        }
        if file.offset != 0 || file.bytes != 126 << 20 || file.access != 3 {
            return Err("Linux cohort geometry");
        }
        let w = fabric::shared(
            file.node,
            Permit {
                offset: 0,
                bytes: file.bytes,
                write: true,
                manager_epoch: file.manager,
                alloc_gen: file.allocation,
                join_gen: file.join,
            },
        )?;
        self.window = Some(w);
        Ok(w)
    }
}

impl Vm {
    fn scan(&self, root: u64, va: u64) -> Check<(Option<Frame>, u64)> {
        let (val, next) = self.tables.lookup(root, va).map_err(|_| "cohort table")?;
        if val == 0 || val == RESERVED {
            return Ok((None, next));
        }
        Ok((Some(self.decode(val).map_err(|_| "cohort leaf")?), next))
    }
    pub(crate) fn initialize_cohort(&mut self, file: &FilePermit) -> Check<()> {
        if file.node != 1 || self.cohort.window.is_some() || self.count as u64 * PAGE != file.bytes
        {
            return Err("Linux initial cohort");
        }
        self.cohort.bind(file)?;
        Ok(())
    }
    fn prepare_cohort(&mut self, file: &FilePermit) -> Check<()> {
        if self.external.is_some()
            || self.count as u64 * PAGE != file.bytes
            || self.cohort.root != 0 && self.cohort.root != self.current
        {
            return Err("Linux cohort root");
        }
        self.edit_root(self.current);
        let window = self.cohort.bind(file)?;
        self.cohort.root = self.current;
        let mut va = FIRST;
        let mut added = 0;
        while va < LIMIT {
            let (f, next) = self.scan(self.current, va)?;
            if let Some(mut frame) = f
                && frame.perm != 0
            {
                if frame.cow {
                    self.cow(va).map_err(|_| "worker Cow")?;
                    frame = self.frame(va).map_err(|_| "worker private frame")?;
                }
                let i = frame.index;
                if !self.cohort.active(i) {
                    let alias = self.alias(frame);
                    fabric::with_range(&window, i as u64 * PAGE, PAGE, true, |dst| {
                        // SAFETY: private source has no live user and the
                        // temporary destination is held by this owner.
                        unsafe {
                            crate::usercopy::fragment(alias as *const u8, dst, PAGE as usize)
                        }
                    })?;
                    if frame.perm & WRITE != 0 || self.shared(i) {
                        if i == 0 || frame.perm & EXEC != 0 || !self.shared(i) && self.refs(i) > 1 {
                            return Err("ambiguous mutable alias");
                        }
                        self.cohort.live[i / 64] |= 1 << (i % 64);
                        added += 1;
                    }
                }
            }
            va = next;
        }
        let roots: [u64; 256] = *self.metadata_mut().roots;
        let mut active = 0;
        for root in roots.into_iter().filter(|r| *r != 0) {
            active += 1;
            let mut va = FIRST;
            while va < LIMIT {
                let (f, next) = self.scan(root, va)?;
                if let Some(frame) = f
                    && self.cohort.active(frame.index)
                {
                    self.install(root, va, frame).map_err(|_| "cohort alias")?;
                }
                va = next;
            }
        }
        crate::platform::log(format_args!(
            "GLENDA:LINUX cohort stopped roots={active} promoted={added}"
        ));
        self.cohort.dirty = false;
        self.cohort.cursor = FIRST;
        self.cohort.digest = Sha256::new();
        Ok(())
    }

    /// Ordered chunks are sent on the same authenticated link before the
    /// first continuation and whenever a mapping changes. No PA is sent.
    pub(crate) fn export_cohort(&mut self, file: &FilePermit, p: &mut [u64; 176]) -> Check<bool> {
        // The exported digest and shared image can span multiple roots.
        crate::resident::parallel::quiesce();
        if self.cohort.root == 0 || self.cohort.dirty {
            self.prepare_cohort(file)?;
        }
        if self.cohort.cursor >= LIMIT {
            return Ok(false);
        }
        p.fill(0);
        p[1] = self.cohort.page + 1;
        p[2] = u64::from_le_bytes(file.record[24..32].try_into().unwrap());
        p[3] = machine::MACHINE.into();
        p[4] = u64::from(self.cohort.cursor == FIRST);
        let mut n = 0;
        while self.cohort.cursor < LIMIT && n < 166 {
            let va = self.cohort.cursor;
            let (f, next) = self.scan(self.current, va)?;
            self.cohort.cursor = next;
            let Some(f) = f.filter(|f| f.perm != 0) else {
                continue;
            };
            let shared = self.cohort.active(f.index);
            let word = (f.index as u64) * SLOT | va | f.perm | if shared { DATA } else { 0 };
            p[10 + n] = word;
            n += 1;
            self.cohort.digest.update(word.to_le_bytes());
            if !shared {
                // Digest only private scratch. Never borrow an alias that
                // might be visible to a concurrent user or fabric peer.
                let mut chunk = [0u8; 256];
                for off in (0..PAGE).step_by(chunk.len()) {
                    // SAFETY: Each complete chunk stays in this pinned
                    // frame and is disjoint from our private stack.
                    unsafe {
                        crate::usercopy::fragment(
                            (self.alias(f) + off) as *const u8,
                            chunk.as_mut_ptr(),
                            chunk.len(),
                        )
                    }
                    self.cohort.digest.update(chunk);
                }
            }
        }
        p[5] = n as u64;
        if self.cohort.cursor >= LIMIT {
            p[4] |= 2;
            let digest = self.cohort.digest.clone().finalize();
            for (word, chunk) in p[6..10].iter_mut().zip(digest.chunks_exact(8)) {
                *word = u64::from_le_bytes(chunk.try_into().unwrap());
            }
        }
        self.cohort.page += 1;
        Ok(true)
    }

    pub(crate) fn import_cohort(&mut self, file: &FilePermit, p: &[u64; 176]) -> Check<()> {
        if p[0] != 0
            || p[1] != self.cohort.page + 1
            || p[2] != u64::from_le_bytes(file.record[24..32].try_into().unwrap())
            || p[3] != machine::MACHINE as u64
            || p[4] > 3
            || p[5] > 166
            || p[10 + p[5] as usize..].iter().any(|x| *x != 0)
        {
            return Err("Linux page order");
        }
        self.edit_root(self.current);
        let window = self.cohort.bind(file)?;
        if p[4] & 1 != 0 {
            if self.cohort.cursor != 0 && self.cohort.cursor < LIMIT {
                return Err("interrupted Linux image");
            }
            self.drop_replica()?;
            self.cohort.cursor = FIRST;
            self.cohort.digest = Sha256::new();
            self.cohort.copied = 0;
        }
        if self.cohort.cursor == 0 || self.cohort.cursor >= LIMIT {
            return Err("unexpected Linux chunk");
        }
        for &word in &p[10..10 + p[5] as usize] {
            let idx = word / SLOT;
            let va = word % SLOT & !(PAGE - 1);
            let perm = word & 7;
            let data = word & DATA != 0;
            if va < self.cohort.cursor
                || va >= LIMIT
                || idx * PAGE >= window.bytes
                || word & 0xff0 != 0
                || !matches!((data, perm), (true, 1 | 3) | (false, 1 | 5))
            {
                return Err("Linux image permission");
            }
            self.cohort.cursor = va + PAGE;
            self.cohort.digest.update(word.to_le_bytes());
            self.cohort.copied += 1;
            if data {
                self.tables
                    .prepare(self.current, va, false, 0)
                    .map_err(|_| "Linux replica table")?;
                self.tables
                    .set_leaf(
                        self.current,
                        va,
                        machine::leaf(window.pa + idx * PAGE, USER | perm as u32, 0, false),
                    )
                    .map_err(|_| "Linux data alias")?;
            } else {
                self.map(va, PAGE, 3, 0).map_err(|_| "Linux private map")?;
                let mut page = [0u8; 4096];
                fabric::with_range(&window, idx * PAGE, PAGE, false, |src| {
                    // SAFETY: the registered storage is readable and
                    // temporarily aliased only for copying to private RAM.
                    unsafe { crate::usercopy::fragment(src, page.as_mut_ptr(), 4096) }
                })?;
                self.cohort.digest.update(page);
                self.write(va, &page, None)
                    .map_err(|_| "Linux private page")?;
                self.protect(va, PAGE, perm, false)
                    .map_err(|_| "Linux private permission")?;
            }
        }
        self.cohort.page += 1;
        if p[4] & 2 != 0 {
            let digest = self.cohort.digest.clone().finalize();
            if !p[6..10]
                .iter()
                .zip(digest.chunks_exact(8))
                .all(|(w, c)| w.to_le_bytes() == c)
            {
                return Err("Linux image content");
            }
            self.cohort.cursor = LIMIT;
            crate::platform::log(format_args!(
                "GLENDA:LINUX cohort validated pages={}",
                self.cohort.copied
            ));
        }
        Ok(())
    }
    pub(crate) fn ready_cohort(&self, pc: u64) -> bool {
        self.cohort.cursor == LIMIT && self.frame(pc).is_ok_and(|f| f.perm == 5)
    }
    pub(crate) fn drop_replica(&mut self) -> Check<()> {
        self.edit_root(self.current);
        let w = self.cohort.window.ok_or("missing Linux window")?;
        let mut va = FIRST;
        while va < LIMIT {
            let (v, next) = self
                .tables
                .lookup(self.current, va)
                .map_err(|_| "replica PTE")?;
            if v != 0 {
                if self.decode(v).is_ok() {
                    self.unmap(va, PAGE)
                        .map_err(|_| "replica private release")?;
                } else {
                    let pa = if RISCV {
                        (v >> 10) << 12
                    } else {
                        v & 0x000f_ffff_ffff_f000
                    };
                    if pa < w.pa || pa >= w.pa + w.bytes {
                        return Err("replica grant");
                    }
                    self.tables
                        .set_leaf(self.current, va, 0)
                        .map_err(|_| "replica data removal")?;
                }
            }
            va = next;
        }
        Ok(())
    }
    pub(crate) fn close_cohort(&mut self, node: u64) -> Check<()> {
        let w = self.cohort.window.take().ok_or("Linux cohort not active")?;
        // SAFETY: called only after Vm::finish has verified all roots
        // retired and no user lease remains outstanding.
        unsafe { fabric::release(node, w) }
    }
}
