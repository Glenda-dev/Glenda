//! Exclusive, single-grant memory domain for the small boot CSpace.
//! The caller supplies a validated, disjoint physical grant. No mappings,
//! DMA or cross-space transfers are exported from this domain.
use crate::{
    cspace::{AGAIN, BUSY, EXHAUSTED, NO_RESOURCE, STALE, Space},
    invoke::{DENIED, INVALID, RANGE, UNSUPPORTED, WRONG_TYPE},
};

pub const ROOT: u64 = 1;
const Q: u64 = 1;
const CTL: u64 = 16;
const R: u64 = 32;
const W: u64 = 64;
const X: u64 = 128;
const CREATE: u64 = 512;
const UNTYPED: u64 = 31 | CREATE;
const FRAME: u64 = 511;
const STEP: u64 = 4096;

/// Snapshot of the eight little-endian words in §6.5.
pub type Shape = [u64; 8];

#[derive(Clone, Copy, Default)]
struct Range {
    parent: u64,
    offset: u64,
    oid: u64,
    pa: u64,
    bytes: u64,
}

#[derive(Clone, Copy)]
struct Drain {
    subject: u64,
    // Each object can be reclaimed only once, so its oid uniquely
    // identifies its ticket within this domain.
    oid: u64,
    remaining: u64,
}

/// A compact sorted index for bounded boot grants. Moving entries never
/// invalidates a reference because all dependencies use stable object IDs.
pub struct Memory<'a, const N: usize> {
    space: Space<N>,
    ram: Option<&'a mut [u8]>,
    attr: u64,
    page: u64,
    root: Range,
    last: u64,
    ranges: [Range; N],
    count: usize,
    tickets: [Option<Drain>; N],
}

impl<'a, const N: usize> Memory<'a, N> {
    pub fn ram(
        memory: &'a mut [u8],
        pa: u64,
        page: u64,
        uncached: bool,
        partition: u64,
    ) -> Result<Self, i64> {
        let bytes = memory.len() as u64;
        Self::new(Some(memory), pa, bytes, page, uncached as u64, partition)
    }

    pub fn device(pa: u64, bytes: u64, page: u64, partition: u64) -> Result<Self, i64> {
        Self::new(None, pa, bytes, page, 2, partition)
    }

    fn new(
        ram: Option<&'a mut [u8]>,
        pa: u64,
        bytes: u64,
        page: u64,
        attr: u64,
        partition: u64,
    ) -> Result<Self, i64> {
        if !(1..=256).contains(&N) || partition == 0 {
            return Err(INVALID);
        }
        if !(4096..=65536).contains(&page)
            || !page.is_power_of_two()
            || !pa.is_multiple_of(page)
            || bytes == 0
            || !bytes.is_multiple_of(page)
            || pa.checked_add(bytes).is_none()
        {
            return Err(RANGE);
        }
        let mut space = Space::new(partition);
        space.install(ROOT, ROOT, 1, UNTYPED, true)?;
        Ok(Self {
            space,
            ram,
            attr,
            page,
            root: Range {
                oid: ROOT,
                pa,
                bytes,
                ..Range::default()
            },
            last: ROOT,
            ranges: [Range::default(); N],
            count: 0,
            tickets: [None; N],
        })
    }

    fn target(&self, h: u64, ty: u16, rights: u64) -> Result<Range, i64> {
        let view = self.space.lookup(h)?;
        if view.ty != ty {
            return Err(WRONG_TYPE);
        }
        if rights & !view.rights != 0 {
            return Err(DENIED);
        }
        if view.oid == ROOT {
            return Ok(self.root);
        }
        self.ranges[..self.count]
            .iter()
            .find(|r| r.oid == view.oid)
            .copied()
            .ok_or(STALE)
    }

    fn validate(&self, [ty, rights, bytes, b, c, d, e, z]: Shape) -> Result<(u64, u64), i64> {
        let allowed = match ty {
            1 => UNTYPED,
            2 if self.ram.is_none() => FRAME & !X,
            2 => FRAME,
            3..=9 if self.ram.is_none() => return Err(DENIED),
            3..=9 => return Err(UNSUPPORTED),
            _ => return Err(INVALID),
        };
        if rights >> 20 != 0 || b | c | d | e | z != 0 {
            return Err(INVALID);
        }
        if rights & (Q | CTL) != Q | CTL || rights & !allowed != 0 {
            return Err(DENIED);
        }
        if bytes == 0 || !bytes.is_multiple_of(self.page) {
            return Err(RANGE);
        }
        Ok((self.page, bytes))
    }

    pub fn layout(&self, h: u64, shape: Shape) -> Result<(u64, u64), i64> {
        self.target(h, 1, Q)?;
        self.validate(shape)
    }

    fn lower(&self, parent: u64, offset: u64) -> usize {
        self.ranges[..self.count].partition_point(|r| (r.parent, r.offset) < (parent, offset))
    }

    fn children(&self, parent: u64) -> impl Iterator<Item = &Range> {
        self.ranges[self.lower(parent, 0)..self.count]
            .iter()
            .take_while(move |r| r.parent == parent)
    }

    pub fn usage(&self, h: u64) -> Result<(u64, u64), i64> {
        let src = self.target(h, 1, Q)?;
        Ok(self
            .children(src.oid)
            .fold((0, 0), |(count, bytes), r| (count + 1, bytes + r.bytes)))
    }

    fn extent(&self, src: Range, offset: u64, bytes: u64) -> Result<u64, i64> {
        let end = offset.checked_add(bytes).ok_or(RANGE)?;
        if end > src.bytes
            || bytes == 0
            || !offset.is_multiple_of(self.page)
            || !bytes.is_multiple_of(self.page)
        {
            return Err(RANGE);
        }
        Ok(end)
    }

    fn zero(&mut self, pa: u64, bytes: u64) {
        if let Some(memory) = &mut self.ram {
            // Every descendant is contained in the checked root slice.
            let start = (pa - self.root.pa) as usize;
            for part in memory[start..start + bytes as usize].chunks_mut(STEP as usize) {
                part.fill(0);
            }
        }
    }

    pub fn retype(
        &mut self,
        h: u64,
        offset: u64,
        bytes: u64,
        shape: Shape,
    ) -> Result<(u64, u64), i64> {
        let src = self.target(h, 1, CREATE)?;
        if self.validate(shape)?.1 != bytes {
            return Err(RANGE);
        }
        let end = self.extent(src, offset, bytes)?;
        let i = self.lower(src.oid, offset);
        if self.ranges[..i]
            .last()
            .is_some_and(|r| r.parent == src.oid && r.offset + r.bytes > offset)
            || self.ranges[i..self.count]
                .first()
                .is_some_and(|r| r.parent == src.oid && r.offset < end)
        {
            return Err(BUSY);
        }
        if self.count == N {
            return Err(NO_RESOURCE);
        }
        let oid = self.last.checked_add(1).ok_or(EXHAUSTED)?;
        let handle = self.space.free_handle()?;
        // Exclusive access hides the installation until initialization is
        // complete. No fallible operation follows this reservation.
        self.space
            .install(handle, oid, shape[0] as u16, shape[1], false)?;
        let pa = src.pa + offset;
        if shape[0] == 2 {
            self.zero(pa, bytes);
        }
        self.ranges.copy_within(i..self.count, i + 1);
        self.ranges[i] = Range {
            parent: src.oid,
            offset,
            oid,
            pa,
            bytes,
        };
        self.last = oid;
        self.count += 1;
        Ok((handle, oid))
    }

    pub fn derive(&mut self, h: u64, rights: u64) -> Result<u64, i64> {
        self.space.derive(h, rights, 0)
    }

    pub fn close(&mut self, h: u64) -> Result<(), i64> {
        let view = self.space.lookup(h)?;
        if view.ty == 1
            && view.rights & CTL != 0
            && (self.children(view.oid).next().is_some()
                || self.space.other_with(view.oid, h, CREATE))
            && !self.space.other_with(view.oid, h, CTL)
        {
            return Err(BUSY);
        }
        self.space.close(h)
    }

    pub fn frame_info(&self, h: u64) -> Result<(u64, u64), i64> {
        Ok((self.target(h, 2, Q)?.bytes, self.attr))
    }

    fn access(
        &self,
        h: u64,
        right: u64,
        offset: u64,
        len: usize,
    ) -> Result<core::ops::Range<usize>, i64> {
        let frame = self.target(h, 2, right)?;
        if self.ram.is_none() {
            return Err(DENIED);
        }
        if !(1..=992).contains(&len) || offset.checked_add(len as u64).ok_or(RANGE)? > frame.bytes {
            return Err(RANGE);
        }
        let start = (frame.pa - self.root.pa + offset) as usize;
        Ok(start..start + len)
    }

    pub fn read_bytes(&self, h: u64, offset: u64, out: &mut [u8]) -> Result<usize, i64> {
        let range = self.access(h, R, offset, out.len())?;
        out.copy_from_slice(&self.ram.as_ref().ok_or(DENIED)?[range]);
        Ok(out.len())
    }

    pub fn write_bytes(&mut self, h: u64, offset: u64, data: &[u8]) -> Result<usize, i64> {
        let range = self.access(h, W, offset, data.len())?;
        self.ram.as_mut().ok_or(DENIED)?[range].copy_from_slice(data);
        Ok(data.len())
    }

    /// On success the caller reports PENDING with the returned ticket.
    pub fn reclaim(&mut self, subject: u64, h: u64, offset: u64, bytes: u64) -> Result<u64, i64> {
        let src = self.target(h, 1, CTL)?;
        if subject == 0 {
            return Err(INVALID);
        }
        self.extent(src, offset, bytes)?;
        let i = self.lower(src.oid, offset);
        let oid = self.ranges[..self.count]
            .get(i)
            .filter(|r| (r.parent, r.offset, r.bytes) == (src.oid, offset, bytes))
            .ok_or(RANGE)?
            .oid;
        if self.space.retained(oid)
            || self.children(oid).next().is_some()
            || self.tickets.iter().flatten().any(|t| t.oid == oid)
        {
            return Err(BUSY);
        }
        let slot = self
            .tickets
            .iter_mut()
            .find(|t| t.is_none())
            .ok_or(NO_RESOURCE)?;
        *slot = Some(Drain {
            subject,
            oid,
            remaining: bytes,
        });
        Ok(oid)
    }

    fn ticket(&self, subject: u64, id: u64) -> Result<usize, i64> {
        self.tickets
            .iter()
            .position(|v| v.is_some_and(|t| t.subject == subject && t.oid == id))
            .ok_or(STALE)
    }

    /// One bounded RAM scrub per poll. Device grants have no byte access.
    pub fn progress(&mut self, subject: u64, id: u64) -> Result<(), i64> {
        let pos = self.ticket(subject, id)?;
        let mut drain = self.tickets[pos].ok_or(STALE)?;
        if drain.remaining == 0 {
            return Ok(());
        }
        let i = self.ranges[..self.count]
            .iter()
            .position(|r| r.oid == id)
            .ok_or(STALE)?;
        if self.ram.is_some() {
            let chunk = drain.remaining.min(STEP);
            drain.remaining -= chunk;
            self.zero(self.ranges[i].pa + drain.remaining, chunk);
        } else {
            drain.remaining = 0;
        }
        self.tickets[pos] = Some(drain);
        if drain.remaining != 0 {
            return Err(AGAIN);
        }
        self.ranges.copy_within(i + 1..self.count, i);
        self.count -= 1;
        Ok(())
    }

    pub fn finish(&mut self, subject: u64, id: u64) -> Result<(), i64> {
        let pos = self.ticket(subject, id)?;
        if self.tickets[pos].ok_or(STALE)?.remaining != 0 {
            return Err(AGAIN);
        }
        self.tickets[pos] = None;
        Ok(())
    }
}

fn shape(ty: u64, rights: u64, bytes: u64) -> Shape {
    [ty, rights, bytes, 0, 0, 0, 0, 0]
}

/// Exercise the first 4 KiB of an exclusive platform scratch grant.
pub fn exercise_ram(memory: &mut [u8], pa: u64) -> Result<(), i64> {
    let page = memory.get_mut(..STEP as usize).ok_or(RANGE)?;
    let mut domain = Memory::<6>::ram(page, pa, STEP, false, 1)?;
    let area = shape(1, UNTYPED, STEP);
    let frame = shape(2, FRAME, STEP);
    let (child, _) = domain.retype(ROOT, 0, STEP, area)?;
    let (h, _) = domain.retype(child, 0, STEP, frame)?;
    let mut data = [1; 4];
    domain.read_bytes(h, STEP - 4, &mut data)?;
    if data != [0; 4] || domain.usage(ROOT)? != (1, STEP) || domain.close(child) != Err(BUSY) {
        return Err(INVALID);
    }
    domain.write_bytes(h, STEP - 4, b"RAM!")?;
    let alias = domain.derive(h, R)?;
    domain.close(h)?;
    domain.read_bytes(alias, STEP - 4, &mut data)?;
    if data != *b"RAM!" || domain.reclaim(1, child, 0, STEP) != Err(BUSY) {
        return Err(INVALID);
    }
    domain.close(alias)?;
    for parent in [child, ROOT] {
        let id = domain.reclaim(1, parent, 0, STEP)?;
        if domain.retype(parent, 0, STEP, frame) != Err(BUSY) || domain.finish(1, id) != Err(AGAIN)
        {
            return Err(INVALID);
        }
        domain.progress(1, id)?;
        domain.finish(1, id)?;
        if domain.usage(parent)? != (0, 0) || domain.finish(1, id) != Err(STALE) {
            return Err(INVALID);
        }
        if parent == child {
            domain.close(child)?;
        }
    }
    if page.iter().any(|&v| v != 0) {
        return Err(INVALID);
    }
    Ok(())
}

pub fn exercise() -> Result<(), i64> {
    exercise_ram(&mut [0xa5; STEP as usize], 0)?;
    let mut device = Memory::<4>::device(0x1000, STEP, STEP, 1)?;
    let (h, _) = device.retype(ROOT, 0, STEP, shape(2, FRAME & !X, STEP))?;
    if device.frame_info(h)? != (STEP, 2)
        || device.write_bytes(h, 0, &[1]) != Err(DENIED)
        || device.read_bytes(h, 0, &mut [0]) != Err(DENIED)
    {
        return Err(INVALID);
    }
    device.close(h)?;
    let id = device.reclaim(1, ROOT, 0, STEP)?;
    device.progress(1, id)?;
    device.finish(1, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: u64 = STEP;

    #[test]
    fn startup_and_grant_limits() {
        exercise().unwrap();
        assert!(matches!(
            Memory::<4>::device(u64::MAX - P + 1, P, P, 1),
            Err(RANGE)
        ));
        assert!(matches!(Memory::<4>::device(1, P, P, 1), Err(RANGE)));
        let mut device = Memory::<4>::device(0, P, P, 1).unwrap();
        let (child, _) = device.retype(ROOT, 0, P, shape(1, UNTYPED, P)).unwrap();
        assert_eq!(device.layout(child, shape(2, FRAME, P)), Err(DENIED));
        assert_eq!(device.layout(child, shape(3, Q | CTL, P)), Err(DENIED));
        let (h, _) = device.retype(child, 0, P, shape(2, FRAME & !X, P)).unwrap();
        assert_eq!(device.frame_info(h), Ok((P, 2)));
    }

    #[test]
    fn exact_ranges_and_bounded_scrub() {
        let mut mem = [0xa5; 16384];
        let mut m = Memory::<8>::ram(&mut mem, 0x10000, P, true, 1).unwrap();
        let small = shape(2, FRAME, P);
        let large = shape(2, FRAME, 2 * P);
        let (h, oid) = m.retype(ROOT, P, 2 * P, large).unwrap();
        assert_eq!(m.frame_info(h), Ok((2 * P, 1)));
        assert_eq!(m.retype(ROOT, 0, 2 * P, large), Err(BUSY));
        assert_eq!(m.retype(ROOT, 2 * P, P, small), Err(BUSY));
        m.retype(ROOT, 3 * P, P, small).unwrap();
        m.write_bytes(h, P - 1, &[9, 8]).unwrap();
        m.close(h).unwrap();
        assert_eq!(m.reclaim(1, ROOT, P, P), Err(RANGE));
        assert_eq!(m.reclaim(1, ROOT, 2 * P, P), Err(RANGE));
        let id = m.reclaim(1, ROOT, P, 2 * P).unwrap();
        assert_eq!(m.progress(2, id), Err(STALE));
        assert_eq!(m.progress(1, id), Err(AGAIN));
        assert_eq!(m.usage(ROOT), Ok((2, 3 * P)));
        assert_eq!(m.reclaim(1, ROOT, P, 2 * P), Err(BUSY));
        m.retype(ROOT, 0, P, small).unwrap();
        m.progress(1, id).unwrap();
        m.progress(1, id).unwrap();
        assert_eq!(m.usage(ROOT), Ok((2, 2 * P)));
        assert!(m.ram.as_ref().unwrap().iter().all(|&v| v == 0));
        let (new, new_oid) = m.retype(ROOT, P, 2 * P, large).unwrap();
        assert_ne!(new, h);
        assert_ne!(new_oid, oid);
        m.finish(1, id).unwrap();
        assert_eq!(m.progress(1, id), Err(STALE));
    }

    #[test]
    fn invalid_inputs_and_slot_pressure_are_atomic() {
        let mut mem = [0xcc; 8192];
        let mut m = Memory::<3>::ram(&mut mem, 0, P, false, 1).unwrap();
        let frame = shape(2, FRAME, P);
        let mut bad = frame;
        bad[7] = 1;
        assert_eq!(m.layout(ROOT, bad), Err(INVALID));
        assert_eq!(m.layout(ROOT, shape(2, R, P)), Err(DENIED));
        assert_eq!(m.layout(ROOT, shape(2, FRAME, P - 1)), Err(RANGE));
        assert_eq!(m.retype(ROOT, u64::MAX, P, frame), Err(RANGE));
        assert_eq!(m.retype(ROOT, 1, P, frame), Err(RANGE));
        assert_eq!(m.retype(ROOT, 0, 2 * P, frame), Err(RANGE));
        let (h, _) = m.retype(ROOT, P, P, frame).unwrap();
        let read = m.derive(h, R).unwrap();
        assert_eq!(m.retype(ROOT, 0, P, frame), Err(NO_RESOURCE));
        assert_eq!(m.layout(ROOT, frame), Ok((P, P)));
        assert_eq!(m.usage(ROOT), Ok((1, P)));
        assert_eq!(m.write_bytes(read, 0, &[1]), Err(DENIED));
        assert_eq!(m.read_bytes(read, u64::MAX, &mut [0]), Err(RANGE));
        assert_eq!(m.write_bytes(h, 0, &[]), Err(RANGE));
        assert_eq!(m.write_bytes(h, 0, &[0; 993]), Err(RANGE));
        assert_eq!(m.write_bytes(h, P - 1, &[4, 5]), Err(RANGE));
        assert_eq!(m.write_bytes(h, 0, &[9; 992]), Ok(992));
        assert_eq!(mem[..4096], [0xcc; 4096]);
        assert_eq!(mem[8191], 0);
    }

    #[test]
    fn leases_and_parent_control_survive_close() {
        let mut m = Memory::<6>::device(0, P, P, 1).unwrap();
        let (child, _) = m.retype(ROOT, 0, P, shape(1, UNTYPED, P)).unwrap();
        let creator = m.derive(child, CREATE).unwrap();
        assert_eq!(m.close(child), Err(BUSY));
        let (h, _) = m.retype(creator, 0, P, shape(2, FRAME & !X, P)).unwrap();
        let use_id = m.space.admit(h, R).unwrap();
        m.close(h).unwrap();
        assert_eq!(m.reclaim(1, child, 0, P), Err(BUSY));
        m.space.complete(use_id).unwrap();
        let id = m.reclaim(1, child, 0, P).unwrap();
        m.progress(1, id).unwrap();
        m.close(creator).unwrap();
        m.close(child).unwrap();
        m.finish(1, id).unwrap();
    }
}
