//! Persistent SysV pages are held in one private root that is never published
//! to a task. Attaching adds ordinary shared mappings without copying data.
use super::{FIRST, PAGE, REF_MASK, Vm, machine, range};

const STRIDE: u64 = 8 << 20;

impl Vm {
    pub fn segment(&mut self, action: u64, index: u64, arg: u64, perm: u64) -> Result<u64, i64> {
        if action == 4 {
            return self.futex_page(index, arg, perm);
        }
        if action == 3 && perm == 0 {
            // A private mremap must never turn shared storage into a copy.
            let end = range(index, arg)?;
            let mode = self.frame(index)?.perm;
            let mut va = index;
            while va < end {
                let (value, next) = self.tables.lookup(self.current, va)?;
                let f = self.decode(value)?;
                if self.shared(f.index) {
                    return Err(-95);
                }
                if f.perm != mode {
                    return Err(-14);
                }
                va = next;
            }
            return Ok(mode);
        }
        let i = index as usize;
        let size = *self.segments.get(i).ok_or(-22)?;
        let src = FIRST + STRIDE * index;
        match action {
            0 if perm == 0 && size == 0 && arg <= STRIDE => {
                range(src, arg)?;
                if self.store_root == 0 {
                    self.store_root = self.empty()?;
                }
                let old = self.current;
                self.select(self.store_root)?;
                let result = self.map(src, arg, 3, 2);
                self.select(old)?;
                result?;
                self.segments[i] = arg;
            }
            1 if size != 0 && matches!(perm, 1 | 3) => {
                let end = range(arg, size)?;
                self.map_capacity(arg, end, false)?;
                self.edit_root(self.current);
                for pos in (arg..end).step_by(PAGE as usize) {
                    let result = self.attach_page(pos, src + (pos - arg), perm);
                    if let Err(e) = result {
                        self.clear(self.current, arg, pos)?;
                        self.tables.prune(self.current, machine::TOP, arg, end)?;
                        return Err(e);
                    }
                }
            }
            2 if size != 0 && arg == 0 && perm == 0 => {
                let old = self.current;
                self.select(self.store_root)?;
                let result = self.unmap(src, size);
                self.select(old)?;
                result?;
                self.segments[i] = 0;
            }
            _ => return Err(-22),
        }
        Ok(0)
    }

    // The memory service gives each allocation a non-wrapping lease.
    // Save it without pinning the page. An old waiter cannot match a
    // recycled frame, and no address or lease is returned to user space.
    // Slot zero only classifies a page. Slots 1..64 are owned by the
    // serialized persona, which separately checks the word offset.
    fn futex_page(&mut self, va: u64, slot: u64, compare: u64) -> Result<u64, i64> {
        if slot > 64 || compare > 1 || (slot == 0 && compare != 0) || va & 3 != 0 {
            return Err(-22);
        }
        let external=self.file_key(va);
        if compare!=0 && (external.is_some()||self.file_waiters[slot as usize].is_some()){
            return Ok(u64::from(self.file_waiters[slot as usize]==external));
        }
        if slot!=0 && compare==0 {self.file_waiters[slot as usize]=external;}
        if external.is_some(){return Ok(1)}
        let f = self.frame(va)?;
        if f.perm & 1 == 0 {
            return Err(-14);
        }
        if !self.shared(f.index) {
            return Ok(0);
        }
        let lease = self.metadata_mut().lease[f.index];
        if compare != 0 {
            return Ok(u64::from(self.futex_leases[slot as usize] == lease));
        }
        if slot != 0 {
            self.futex_leases[slot as usize] = lease;
        }
        Ok(1)
    }

    fn attach_page(&mut self, dst: u64, src: u64, perm: u64) -> Result<(), i64> {
        let mut f = self.decode(self.tables.lookup(self.store_root, src)?.0)?;
        if !self.shared(f.index) || self.refs(f.index) >= REF_MASK {
            return Err(-12);
        }
        self.tables.prepare(self.current, dst, false, self.pool)?;
        // On shared leaves the software tag accounts for the extra backing
        // reference. Shared pages always have known dirty state.
        f.tag = true;
        self.change(dst, f, perm)?;
        self.metadata_mut().refs[f.index] += 1;
        Ok(())
    }
}
