//! Current address space only. Never emit frame indices, physical addresses,
//! page-table entries, or contents. The file is a live view, not a snapshot.
use super::{DIRTY, FILE, FIRST, LIMIT, PAGE, RESERVED, SHARED, Vm};
use core::fmt::{self, Write};

struct Window<'a> {
    skip: u64,
    buffer: &'a mut [u8],
    used: usize,
}

impl Write for Window<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let skip = self.skip.min(s.len() as u64);
        self.skip -= skip;
        let src = &s.as_bytes()[skip as usize..];
        let count = src.len().min(self.buffer.len() - self.used);
        self.buffer[self.used..self.used + count].copy_from_slice(&src[..count]);
        self.used += count;
        Ok(())
    }
}

impl Vm {
    /// Snapshot populated user ranges for MCL_CURRENT. Unlike smaps this
    /// neither classifies backing frames nor starts dirty-page tracking.
    /// Each pair denotes [start, end) in bytes and includes PROT_NONE.
    pub fn mapped_ranges(&self, pairs: &mut [[u64; 2]]) -> Result<u64, i64> {
        let mut addr = FIRST;
        let mut used = 0;
        while addr < LIMIT {
            let (value, next) = self.tables.lookup(self.current, addr)?;
            let end = next.min(LIMIT);
            if value != 0 {
                if used != 0 && pairs[used - 1][1] == addr {
                    pairs[used - 1][1] = end;
                } else {
                    *pairs.get_mut(used).ok_or(-12)? = [addr, end];
                    used += 1;
                }
            }
            addr = end;
        }
        Ok(used as u64)
    }

    /// Report only this stopped task's backing, without faulting in pages or
    /// enabling dirty tracking. Return an initialized prefix up to a hole.
    pub fn residency(&self, va: u64, out: &mut [u8]) -> Result<u64, i64> {
        let end = super::range(va, out.len() as u64 * PAGE).map_err(|_| -12)?;
        let mut addr = va;
        let mut done = 0;
        while addr < end {
            let (value, next) = self.tables.lookup(self.current, addr)?;
            if value == 0 {
                break;
            }
            let frame = self.decode(value)?;
            // A guard has neither accessible backing nor a private frame.
            // A present zero-page alias is readable without I/O, and a
            // materialized frame stays resident when protected with NONE.
            let resident = frame.index != 0 || frame.perm != 0;
            addr = next.min(end);
            let stop = ((addr - va) / PAGE) as usize;
            out[done..stop].fill(u8::from(resident));
            done = stop;
        }
        if done == 0 { Err(-12) } else { Ok(done as u64) }
    }

    // The first successful MADV_FREE or smaps read enables accounting for
    // this address space. Existing eager writable leaves remain unknown
    // until a real write or successful MADV_FREE establishes their state.
    fn track_writes(&mut self) -> Result<(), i64> {
        if self.tracking[self.slot] {
            return Ok(());
        }
        self.edit_root(self.current);
        let mut addr = FIRST;
        while addr < LIMIT {
            let (value, next) = self.tables.lookup(self.current, addr)?;
            if value & super::TAG != 0 {
                let mut frame = self.decode(value)?;
                if !self.shared(frame.index) && frame.perm & super::WRITE != 0 && !frame.cow {
                    frame.cow = true;
                    self.install(self.current, addr, frame)?;
                }
            }
            addr = next;
        }
        self.tracking[self.slot] = true;
        Ok(())
    }

    // MADV_FREE is advisory. Retain contents and tag a unique anonymous
    // page clean. A subsequent store must fault, including a kernel copyout.
    // Do not reset dirty state on a page shared with another process.
    pub fn lazy_free(&mut self, va: u64, bytes: u64) -> Result<(), i64> {
        let end = super::range(va, bytes)?;
        let mut addr = va;
        while addr < end {
            let (value, next) = self.tables.lookup(self.current, addr)?;
            if value == 0 {
                return Err(-12);
            }
            if value != RESERVED {
                let f = self.decode(value)?;
                if f.index != 0 && self.frame_state(f.index) & (SHARED | FILE) != 0 {
                    return Err(-22);
                }
            }
            addr = next;
        }
        self.track_writes()?;
        self.edit_root(self.current);
        self.edit_aliases(bytes, |vm| {
            let mut addr = va;
            while addr < end {
                let (value, next) = vm.tables.lookup(vm.current, addr)?;
                if value != RESERVED {
                    let f = vm.decode(value)?;
                    if f.index != 0 && vm.refs(f.index) == 1 {
                        vm.metadata_mut().refs[f.index] &= !DIRTY;
                        vm.change(addr, super::Frame { tag: false, ..f }, f.perm)?;
                    }
                }
                addr = next;
            }
            Ok(())
        })
    }

    // Coalesce adjacent leaves of identical access, backing and accounting
    // class. Split at clean/dirty or shared/private transitions so that
    // neighboring dirty pages cannot hide an untouched page.
    pub fn smaps(&mut self, skip: u64, dst: &mut [u8]) -> Result<u64, i64> {
        self.track_writes()?;
        let mut out = Window {
            skip,
            buffer: dst,
            used: 0,
        };
        let mut addr = FIRST;
        while addr < LIMIT && out.used < out.buffer.len() {
            let (value, next) = self.tables.lookup(self.current, addr)?;
            if value == 0 {
                addr = next;
                continue;
            }
            let classify = |value| -> Result<_, i64> {
                let f = self.decode(value)?;
                let state = if f.index == 0 {
                    0
                } else {
                    self.frame_state(f.index)
                };
                Ok((
                    f.perm,
                    f.tag && state & SHARED == 0,
                    state & (SHARED | FILE),
                    f.index != 0,
                    state & DIRTY != 0,
                    self.refs(f.index) > 1 + u16::from(f.tag && state & SHARED != 0),
                ))
            };
            let class = classify(value)?;
            let start = addr;
            addr = next;
            while addr < LIMIT {
                let (value, next) = self.tables.lookup(self.current, addr)?;
                if value == 0 || classify(value)? != class {
                    break;
                }
                addr = next;
            }
            let (perm, unknown, kind, resident, dirty, shared) = class;
            let kb = (addr - start) / 1024;
            let rss = if resident { kb } else { 0 };
            let access = if kind & SHARED != 0 { 's' } else { 'p' };
            let mode = ["---", "r--", "-w-", "rw-", "--x", "r-x", "-wx", "rwx"][perm as usize];
            let private_dirty = if dirty && !shared { rss } else { 0 };
            let shared_dirty = if dirty && shared { rss } else { 0 };
            write!(out, "{start:08x}-{addr:08x} {mode}{access} 00000000 00:00 0\nSize: {kb} kB\nRss: {rss} kB\n").map_err(|_| -5)?;
            if unknown {
                writeln!(out, "Dirty_Unknown: {rss} kB").map_err(|_| -5)?;
            } else {
                write!(
                    out,
                    "Shared_Dirty: {shared_dirty} kB\nPrivate_Dirty: {private_dirty} kB\n"
                )
                .map_err(|_| -5)?;
            }
        }
        Ok(out.used as u64)
    }
}
