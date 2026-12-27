//! Weak lookup hints for private, read-only ext4 mappings. The current
//! VFS read supplies every byte. An entry owns no page or inode reference,
//! so closing the last mapping immediately returns its lease.
use super::*;
use spin::Mutex;

#[derive(Clone, Copy)]
struct Entry {
    key: u64,
    version: u64,
    lease: u64,
}

const EMPTY: Entry = Entry {
    key: 0,
    version: 0,
    lease: 0,
};
// One resident VM per kernel. The VM lock spans lease validation,
// comparison and installation. Clear even stale hints on admission.
const SLOTS: usize = 4096;
static HINTS: Mutex<[Entry; SLOTS]> = Mutex::new([EMPTY; SLOTS]);
pub(super) fn reset() {
    HINTS.lock().fill(EMPTY);
}

impl Vm {
    fn readonly_hit(
        &mut self,
        entry: Entry,
        key: u64,
        version: u64,
        bytes: &[u8; PAGE as usize],
    ) -> Option<Frame> {
        if entry.lease == 0 || entry.key != key || entry.version != version {
            return None;
        }
        let index = (entry.lease & ((1 << self.index_bits) - 1)) as usize;
        if index == 0
            || index >= self.count
            || self.metadata_mut().lease[index] != entry.lease
            || self.cohort.active(index)
        {
            return None;
        }
        // Reject external, dirty, shared and saturated frames. The private
        // supervisor alias must also be read-only: a writable mapping may
        // have untracked stores even when the metadata still looks clean.
        let state = self.frame_state(index);
        if state & !REF_MASK != FILE || state & REF_MASK == 0 || state & REF_MASK == REF_MASK {
            return None;
        }
        let frame = Frame {
            index,
            perm: 1,
            cow: false,
            tag: false,
        };
        let alias = self.alias(frame);
        let ignored = if X86 { (1 << 5) | (1 << 6) } else { 0 };
        if self.tables.lookup(self.tables.root, alias).ok()?.0 & !ignored
            != machine::leaf(self.pa(frame), 1, 0, false)
        {
            return None;
        }
        // Never borrow a live user frame as a Rust slice. Timestamps can
        // collide and inode checksums are not data checksums.
        let mut copy = [0u8; 128];
        for (i, part) in bytes.chunks_exact(128).enumerate() {
            // SAFETY: The validated, pinned alias spans this whole page.
            // The stack destination is disjoint from all resident frames.
            unsafe {
                crate::usercopy::fragment((alias as *const u8).add(i * 128), copy.as_mut_ptr(), 128)
            }
            if part != copy {
                return None;
            }
        }
        Some(frame)
    }
    pub(crate) fn populate_readonly(
        &mut self,
        mut va: u64,
        mut src: &[u8],
        tag: u64,
        version: u64,
    ) -> Result<(), i64> {
        // Tag contains final R/RX mode, a 32-bit page offset and inode.
        if !matches!(tag >> 56, 0xa1 | 0xa5)
            || !va.is_multiple_of(PAGE)
            || tag & 0xffffff == 0
            || (tag >> 24 & 0xffff_ffff) + (src.len() as u64).div_ceil(PAGE) > 1 << 32
        {
            return Err(-14);
        }
        self.edit_root(self.current);
        let mut key = tag & 0x00ff_ffff_ffff_ffff;
        while let Some(bytes) = src.first_chunk::<{ PAGE as usize }>() {
            let old = self.frame(va)?;
            if old.index != 0 || !old.cow || old.perm != 3 {
                return Err(-14);
            }
            let slot = ((key >> 24) ^ key.wrapping_mul(0x9e3779b1)) as usize & (SLOTS - 1);
            // Take only a metadata snapshot. Never hold the hint lock
            // through the page-table walk, comparison or allocation.
            let hint = HINTS.lock()[slot];
            if let Some(frame) = self.readonly_hit(hint, key, version, bytes) {
                // The old mapping is the permanent zero page. Publish a
                // read-only leaf. Fork and later mprotect(+W) already use
                // the private reference count to enforce copy-on-write.
                self.install(self.current, va, frame)?;
                self.metadata_mut().refs[frame.index] += 1;
            } else {
                // The existing COW path initializes the full new frame
                // before publication. It stays ineligible until protect
                // clears DIRTY and revokes the writable supervisor alias.
                let frame = self.detach(va, old, Some(bytes))?;
                HINTS.lock()[slot] = Entry {
                    key,
                    version,
                    lease: self.metadata_mut().lease[frame.index],
                };
            }
            va += PAGE;
            key += 1 << 24;
            src = &src[PAGE as usize..];
        }
        self.write(va, src, None)
    }
}
