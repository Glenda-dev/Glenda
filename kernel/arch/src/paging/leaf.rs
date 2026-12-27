//! A short-lived cursor for a detached tree or batched supervisor alias edits.
//! Retain the validated last-level page only inside its 2 MiB span.
//! No raw pointer or Rust borrow of table memory crosses a VM call.
use super::{BIG, PAGE, Tables};

pub(crate) struct Walk {
    root: u64,
    table: u64,
    region: u64,
}

impl Walk {
    /// The caller must finish the walk before pruning or replacing any
    /// last-level table in the current span. An edit of another root does
    /// not invalidate this root's private, low-half path.
    pub(crate) fn new(root: u64) -> Self {
        Self {
            root,
            table: 0,
            region: u64::MAX,
        }
    }

    pub(crate) fn read(&mut self, tables: &Tables, va: u64) -> Result<(u64, u64), i64> {
        let mut addr = va;
        let region = va / BIG;
        if self.region != region {
            self.region = u64::MAX;
            let (page, shift, value) = tables.descend(self.root, va)?;
            if shift != 12 {
                // Preserve the entire hole or guard block, even when
                // entered in its middle. Never allocate on a read.
                return Ok((value, ((va >> shift) + 1) << shift));
            }
            self.region = region;
            self.table = page;
            if value != 0 {
                return Ok((value, va + PAGE));
            }
            addr += PAGE;
        }
        // Consecutive zero PTEs need neither decoding nor individual edits.
        // Stop before the first live entry, including inaccessible PA leaves.
        while addr / BIG == region {
            let value = tables.entry(self.table, addr, 12)?;
            if value != 0 {
                if addr == va {
                    return Ok((value, va + PAGE));
                }
                break;
            }
            addr += PAGE;
        }
        Ok((0, addr))
    }

    pub(crate) fn write(&mut self, tables: &mut Tables, va: u64, value: u64) -> Result<(), i64> {
        let region = va / BIG;
        let slot = if self.region == region {
            tables
                .slot(self.table, (va / PAGE) & 511)
                .map_err(|_| -14)?
        } else {
            let (page, slot) = tables.path_slot(self.root, va, 12, 0)?;
            self.region = region;
            self.table = page;
            slot
        };
        // SAFETY: Same detached-tree rules as set_leaf. Each slot is
        // checked against the allocated CorePool, even on a path hit.
        unsafe { slot.write_volatile(value) };
        Ok(())
    }
}
