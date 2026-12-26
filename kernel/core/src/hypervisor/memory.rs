//! Stage-2 validation and short, pinned copies. A PinnedRam implementation
//! holds a live grant and a translation pin until the copy and coherency
//! operations have completed. All addresses are guest physical addresses.

use super::*;

#[derive(Clone, Copy)]
pub struct Leaf {
    pub vm: u64,
    pub map_id: u64,
    pub base: u64,
    pub bytes: u64,
    pub rights: u64,
    pub private: bool,
    pub ordinary: bool,
    pub invalidating: bool,
}

/// HAL operations must be single acquire/release for naturally aligned
/// scalar widths. Uncertain physical effects must return QUARANTINED.
pub trait PinnedRam {
    fn leaf(&self) -> Leaf;
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<(), i64>;
    fn write(&mut self, offset: u64, snapshot: &[u8]) -> Result<(), i64>;
}

impl Vm {
    /// Check before installation. Alias and ownership checks belong to
    /// the physical frame owner and must remain valid through publication.
    pub fn check_leaf(&self, leaf: Leaf) -> Result<(), i64> {
        self.accepting()?;
        if leaf.vm != self.oid || leaf.map_id == 0 {
            return Err(STALE);
        }
        if leaf.invalidating {
            return Err(BUSY);
        }
        if leaf.bytes == 0 || (leaf.base | leaf.bytes) & 4095 != 0 {
            return Err(INVALID);
        }
        let end = leaf
            .base
            .checked_add(leaf.bytes)
            .filter(|&v| v <= self.plan.limit)
            .ok_or(RANGE)?;
        if leaf.base < self.plan.trap.1 && end > self.plan.trap.0 {
            return Err(DENIED);
        }
        if !leaf.ordinary
            || (leaf.private && self.plan.options & 1 == 0)
            || (!leaf.private && leaf.rights & 0xc0 == 0xc0)
        {
            return Err(DENIED);
        }
        Ok(())
    }

    pub fn publish_version(&mut self, next: u64) -> Result<(), i64> {
        self.accepting()?;
        if next <= self.version {
            return Err(STALE);
        }
        self.version = next;
        Ok(())
    }

    pub fn copy(
        &mut self,
        vm: u64,
        map_id: u64,
        gpa: u64,
        write: bool,
        data: &mut [u8],
        pin: &mut dyn PinnedRam,
    ) -> Result<u64, i64> {
        let leaf = pin.leaf();
        if vm != self.oid || map_id != leaf.map_id {
            return Err(STALE);
        }
        self.check_leaf(leaf)?;
        if leaf.rights & if write { 64 } else { 32 } == 0 {
            return Err(DENIED);
        }
        let offset = gpa.checked_sub(leaf.base).ok_or(RANGE)?;
        if !(1..=992).contains(&data.len())
            || offset
                .checked_add(data.len() as u64)
                .is_none_or(|end| end > leaf.bytes)
        {
            return Err(RANGE);
        }
        let mut buf = [0; 992];
        let tmp = &mut buf[..data.len()];
        let result = if write {
            tmp.copy_from_slice(data);
            pin.write(offset, tmp)
        } else {
            pin.read(offset, tmp)
        };
        if result == Err(QUARANTINED) {
            self.state = State::Isolated;
            self.gate = self.gate.saturating_add(1);
            for c in &mut self.cpus[..self.plan.count] {
                c.stopped = true;
                c.event(8);
            }
        }
        result?;
        if !write {
            data.copy_from_slice(tmp)
        }
        Ok(data.len() as u64)
    }
}
