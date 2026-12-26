//! §21. A bounded, protected table for one canonical QEMU backend.
//! The table and its history persist after a Frame or a device goes away.
//! Only live memory carriers can obtain a Manager from the checked backend.
use super::*;
use crate::cspace::{NO_RESOURCE, REVOKED};
pub(super) const ROOT: u64 = 0x14;
const READ_MAP: u64 = 32 | 256;
const WRITE: u64 = 64;
const PAGE: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub backing: [u64; 2],
    pub epoch: u64,
    pub pa: u64,
    pub slot: u64,
    pub device_gen: u64,
    pub key: u64,
    pub node: u64,
}
#[derive(Clone, Copy)]
struct Binding {
    space: View,
    branch: View,
}
/// Cannot outlive the checked running carrier or its protecting CSpace.
pub struct Manager<'a> {
    pub(super) space: View,
    pub(super) branch: View,
    pub(super) active: core::marker::PhantomData<(&'a Hosted, &'a Space<256>)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub offset: u64,
    pub bytes: u64,
    pub alloc_gen: u64,
    pub join_gen: u64,
    pub manager_epoch: u64,
    pub write: bool,
    pub child_oid: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Preparing,
    Live,
    Revoked,
    Draining,
    Quarantined,
}
#[derive(Clone, Copy)]
struct Entry {
    frame: Frame,
    state: State,
    ticket: u64,
}
pub struct Pool<const P: usize, const N: usize> {
    source: Option<Source>,
    phase: Phase,
    manager: Option<Binding>,
    key: u64,
    last: u64,
    history: [[u64; 2]; P],
    live: [Option<Entry>; N],
}
fn input(c: &Control, op: u64) -> Result<[u64; 8]> {
    if word(c, 0) != 0x1_31434947 || word(c, 1) != (0x0001_0060_0000_0000 | op) {
        return Err(BAD_ABI);
    }
    if word(c, 3) != 0 || c[88..].iter().any(|&x| x != 0) {
        return Err(INVALID);
    }
    Ok(core::array::from_fn(|i| word(c, i + 4)))
}

impl<const P: usize, const N: usize> Default for Pool<P, N> {
    fn default() -> Self {
        Self::new()
    }
}
impl<const P: usize, const N: usize> Pool<P, N> {
    pub const fn new() -> Self {
        Self {
            source: None,
            phase: Phase::Vacant,
            manager: None,
            key: 0,
            last: 1 << 49,
            history: [[0; 2]; P],
            live: [None; N],
        }
    }
    pub fn source_epoch(&self) -> u64 {
        self.key
    }
    /// Publish the sole, contiguous, canonical app backend. No alternate
    /// alias or dynamic generation can coexist, even during retirement.
    ///
    /// # HAL contract
    /// Only the audited HAL can call this. It must have verified the signed
    /// QEMU instance and file identity, participation, exact BAR decoder,
    /// coherent CPU access and exclusion of DMA and any other aliases. A hot
    /// range requires independent confirmation outside the firmware map.
    pub fn discover(&mut self, boot: &BootInfo<'_>, source: Source, hot: bool) -> Result<()> {
        if boot.features() & (1 << 9) == 0 {
            return Err(crate::invoke::UNSUPPORTED);
        }
        self.attach(source, boot.memory(), hot)
    }
    fn attach(
        &mut self,
        s: Source,
        map: impl Iterator<Item = crate::boot::Memory>,
        hot: bool,
    ) -> Result<()> {
        if self.phase != Phase::Vacant {
            return Err(BUSY);
        }
        if s.slot != 9
            || !matches!(s.node, 1 | 2)
            || s.key == 0
            || s.backing == [0; 2]
            || s.device_gen == 0
            || s.epoch == 0
        {
            return Err(INVALID);
        }
        if s.pa == 0 || !s.pa.is_multiple_of(PAGE) || P == 0 {
            return Err(RANGE);
        }
        let bytes = (P as u64).checked_mul(PAGE).ok_or(RANGE)?;
        let end = s.pa.checked_add(bytes).ok_or(RANGE)?;
        let mut deferred = false;
        for r in map {
            let high = r.pa.checked_add(r.bytes).ok_or(RANGE)?;
            if high <= s.pa || r.pa >= end {
                continue;
            }
            if hot
                || deferred
                || r.kind != crate::boot::DEFERRED
                || r.pa != s.pa
                || r.bytes != bytes
                || r.va != 0
                || r.flags != 0
                || r.attr != 0
                || u64::from(r.resource) != s.slot
            {
                return Err(DENIED);
            }
            deferred = true;
        }
        if !hot && !deferred {
            return Err(DENIED);
        }
        if let Some(old) = self.source {
            if old.backing != s.backing || old.node != s.node {
                return Err(DENIED);
            }
            if old.key >= s.key || old.device_gen >= s.device_gen || old.epoch > s.epoch {
                return Err(STALE);
            }
        }
        self.source = Some(s);
        self.phase = Phase::Ready;
        Ok(())
    }
    /// 040D. Full region only; no automatic registration by an Invoke.
    pub fn activate(
        &mut self,
        boot: &BootInfo<'_>,
        s: &mut Space<256>,
        host: &mut Hosted,
        source: Source,
        args: [u64; 4],
        control: &Control,
    ) -> Result<u64> {
        if boot.features() & (1 << 9) == 0 {
            return Err(crate::invoke::UNSUPPORTED);
        }
        let [source_key, device_gen, offset, bytes] = args;
        let [lo, hi, epoch, slot, h, shift, profile, _] = input(control, 0x40d)?;
        if shift != 12 || offset != 0 || bytes != P as u64 * PAGE {
            return Err(RANGE);
        }
        if profile != 2 || slot != 9 || source.slot != slot {
            return Err(DENIED);
        }
        if self.source != Some(source) {
            return Err(STALE);
        }
        if self.phase == Phase::Active {
            return Err(BUSY);
        }
        if self.phase != Phase::Ready {
            return Err(REVOKED);
        }
        if [lo, hi] == [0, 0] || epoch == 0 || device_gen == 0 || source_key == 0 {
            return Err(INVALID);
        }
        if source.backing != [lo, hi]
            || epoch != source.epoch
            || source_key != source.key
            || device_gen != source.device_gen
        {
            return Err(STALE);
        }
        if self.manager.is_some() || self.live.iter().any(Option::is_some) {
            return Err(BUSY);
        }

        let id = self.last.checked_add(1).ok_or(EXHAUSTED)?;
        let (space, branch) = host.bind_manager(s, h, id)?;
        self.key = id;
        self.last = id;
        self.manager = Some(Binding { space, branch });
        self.phase = Phase::Active;
        Ok(id)
    }
    fn auth(&self, manager: &Manager<'_>) -> Result<Source> {
        let m = self.manager.ok_or(REVOKED)?;
        if m.space != manager.space || m.branch != manager.branch {
            return Err(DENIED);
        }
        self.source.ok_or(STALE)
    }
    /// 0105 admission consumes generations even when initialization fails.
    pub fn make(&mut self, m: &Manager<'_>, args: [u64; 4], control: &Control) -> Result<u64> {
        let source = self.auth(m)?;
        let [off, len, alloc, join] = args;
        let [key, region, epoch, mode, access, shift, canonical, _] = input(control, 0x105)?;
        if key != self.key || region != source.epoch {
            return Err(STALE);
        }
        if !matches!(mode, 1 | 2)
            || epoch == 0
            || alloc == 0
            || join == 0
            || !matches!(access, READ_MAP | 352)
        {
            return Err(INVALID);
        }
        if mode != source.node {
            return Err(DENIED);
        }
        let end = off.checked_add(len).ok_or(RANGE)?;
        if shift != 12
            || canonical != off
            || len == 0
            || (off | len) & 4095 != 0
            || end > PAGE * P as u64
        {
            return Err(RANGE);
        }
        if self
            .live
            .iter()
            .flatten()
            .any(|v| off < v.frame.offset + v.frame.bytes && v.frame.offset < end)
        {
            return Err(BUSY);
        }
        let hist = &mut self.history[(off / PAGE) as usize..(end / PAGE) as usize];
        if hist
            .iter()
            .any(|v| *v >= [alloc, join] || mode == 1 && v[0] >= alloc)
        {
            return Err(STALE);
        }
        let slot = self
            .live
            .iter_mut()
            .find(|v| v.is_none())
            .ok_or(NO_RESOURCE)?;
        let id = self.last.checked_add(1).ok_or(EXHAUSTED)?;
        let frame = Frame {
            offset: off,
            bytes: len,
            alloc_gen: alloc,
            join_gen: join,
            manager_epoch: epoch,
            write: access & WRITE != 0,
            child_oid: id,
        };
        hist.fill([alloc, join]);
        self.last = id;
        *slot = Some(Entry {
            frame,
            state: State::Preparing,
            ticket: id,
        });
        Ok(id)
    }
    /// 0502. A failed initialization is isolated; no access token is published.
    pub fn finish(&mut self, m: &Manager<'_>, ticket: u64, initialized: bool) -> Result<Frame> {
        self.auth(m)?;
        let e = self
            .live
            .iter_mut()
            .flatten()
            .find(|e| e.ticket == ticket && e.state == State::Preparing)
            .ok_or(STALE)?;
        if !initialized {
            e.state = State::Quarantined;
            return Err(QUARANTINED);
        }
        e.state = State::Live;
        Ok(e.frame)
    }
    pub fn lookup(&self, oid: u64) -> Result<Frame> {
        if self.manager.is_none() {
            return Err(REVOKED);
        }
        self.live
            .iter()
            .flatten()
            .find(|e| e.frame.child_oid == oid && e.state == State::Live)
            .map(|e| e.frame)
            .ok_or(STALE)
    }
    /// 0006 completion, only after the platform fencing acknowledgement.
    pub fn fenced(&mut self, m: &Manager<'_>, oid: u64) -> Result<()> {
        self.auth(m)?;
        let e = self
            .live
            .iter_mut()
            .flatten()
            .find(|e| e.frame.child_oid == oid && e.state == State::Live)
            .ok_or(STALE)?;
        e.state = State::Revoked;
        Ok(())
    }
    /// 0106 has no memory access. It cannot clear a shared page on exit.
    pub fn release(&mut self, m: &Manager<'_>, args: [u64; 4]) -> Result<u64> {
        self.auth(m)?;
        let [off, len, id, join] = args;
        let e = self
            .live
            .iter_mut()
            .flatten()
            .find(|e| e.frame.child_oid == id)
            .ok_or(STALE)?;
        if [off, len, join] != [e.frame.offset, e.frame.bytes, e.frame.join_gen] {
            return Err(STALE);
        }
        if e.state != State::Revoked {
            return Err(BUSY);
        }
        self.last = self.last.checked_add(1).ok_or(EXHAUSTED)?;
        e.state = State::Draining;
        e.ticket = self.last;
        Ok(e.ticket)
    }
    pub fn drained(&mut self, m: &Manager<'_>, ticket: u64) -> Result<u64> {
        self.auth(m)?;
        let slot = self
            .live
            .iter_mut()
            .find(|v| v.is_some_and(|e| e.ticket == ticket && e.state == State::Draining))
            .ok_or(STALE)?;
        slot.take().map(|e| e.frame.child_oid).ok_or(STALE)
    }
    pub fn offline(&mut self, slot: u64, generation: u64) -> Result<()> {
        let s = self.source.ok_or(STALE)?;
        if s.slot != slot
            || s.device_gen != generation
            || !matches!(self.phase, Phase::Ready | Phase::Active)
        {
            return Err(STALE);
        }
        self.phase = Phase::Closing;
        self.manager = None;
        for e in self.live.iter_mut().flatten() {
            e.state = State::Quarantined;
        }
        Ok(())
    }
    /// # HAL contract
    /// Requires final HAL acknowledgement for this exact key, after all
    /// CPU translations, in-flight copies, mappings and device reachability
    /// have been drained and the old management CSpace retired. No timeout
    /// may stand in for the acknowledgement.
    pub fn complete_removal(&mut self, key: u64, generation: u64) -> Result<()> {
        let s = self.source.ok_or(STALE)?;
        if s.key != key || s.device_gen != generation || self.phase != Phase::Closing {
            return Err(STALE);
        }
        self.phase = Phase::Vacant;
        self.live.fill(None);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Vacant,
    Ready,
    Active,
    Closing,
}
#[cfg(test)]
mod tests {
    use super::*;
    type Test = Pool<8, 4>;
    const S: Source = Source {
        backing: [7, 13],
        epoch: 4,
        pa: PAGE * 8,
        slot: 9,
        device_gen: 5,
        key: 6,
        node: 1,
    };
    fn map() -> crate::boot::Memory {
        crate::boot::Memory {
            pa: S.pa,
            va: 0,
            bytes: 8 * PAGE,
            kind: crate::boot::DEFERRED,
            attr: 0,
            flags: 0,
            node: 0,
            resource: 9,
        }
    }
    fn bind(p: &mut Test) -> Manager<'static> {
        let space = View {
            oid: 1,
            ty: 4,
            rights: 7,
            tag: 0,
            branch: 22,
        };
        let branch = View {
            oid: 2,
            ty: 1,
            rights: 15,
            tag: 0,
            branch: 23,
        };
        p.phase = Phase::Active;
        p.manager = Some(Binding { space, branch });
        p.key += 1;
        Manager {
            space,
            branch,
            active: core::marker::PhantomData,
        }
    }
    fn c(key: u64, mode: u64, offset: u64) -> Control {
        let mut data = [0; 1024];
        for (dst, v) in data.as_chunks_mut::<8>().0.iter_mut().zip([
            0x1_31434947u64,
            0x0001_0060_0000_0105,
            123,
            0,
            key,
            S.epoch,
            3,
            mode,
            352,
            12,
            offset,
            0,
        ]) {
            *dst = v.to_le_bytes()
        }
        data
    }
    #[test]
    fn discovery_excludes_boot_aliases_and_awaits_generation_fence() {
        let mut p = Test::new();
        let m = map();
        assert_eq!(p.attach(S, [m].into_iter(), true), Err(DENIED));
        assert_eq!(
            p.attach(S, [crate::boot::Memory { kind: 1, ..m }].into_iter(), false),
            Err(DENIED)
        );
        assert_eq!(
            p.attach(
                S,
                [crate::boot::Memory { va: PAGE, ..m }].into_iter(),
                false
            ),
            Err(DENIED)
        );
        p.attach(S, [m].into_iter(), false).unwrap();
        let manager = bind(&mut p);
        let args = [PAGE, PAGE, 3, 7];
        let id = p.make(&manager, args, &c(1, 1, PAGE)).unwrap();
        assert_eq!(p.finish(&manager, id, false), Err(QUARANTINED));
        assert_eq!(p.make(&manager, args, &c(1, 1, PAGE)), Err(BUSY));
        let hot = Source {
            pa: PAGE * 32,
            device_gen: 6,
            key: 7,
            ..S
        };
        assert_eq!(p.offline(9, 4), Err(STALE));
        p.offline(9, 5).unwrap();
        assert_eq!(p.make(&manager, args, &c(1, 1, PAGE)), Err(REVOKED));
        assert_eq!(p.attach(hot, [m].into_iter(), true), Err(BUSY));
        assert_eq!(p.complete_removal(7, 5), Err(STALE));
        p.complete_removal(6, 5).unwrap();
        assert_eq!(p.complete_removal(6, 5), Err(STALE));
        assert_eq!(p.attach(S, [m].into_iter(), false), Err(STALE));
        assert_eq!(
            p.attach(
                Source {
                    backing: [2, 1],
                    ..hot
                },
                [m].into_iter(),
                true
            ),
            Err(DENIED)
        );
        p.attach(hot, [m].into_iter(), true).unwrap();
        let manager = bind(&mut p);
        assert_eq!(p.make(&manager, args, &c(1, 1, PAGE)), Err(STALE));
        assert_eq!(
            p.make(&manager, [0, 2 * PAGE, 3, 9], &c(2, 1, 0)),
            Err(STALE)
        );
        p.make(&manager, [0, 2 * PAGE, 4, 1], &c(2, 1, 0)).unwrap();
    }
    #[test]
    fn join_release_and_credential_checks() {
        let mut p = Test::new();
        p.attach(Source { node: 2, ..S }, [map()].into_iter(), false)
            .unwrap();
        let mut manager = bind(&mut p);
        let args = [0, PAGE, 1, 1];
        manager.branch.branch += 1;
        assert_eq!(p.make(&manager, args, &c(1, 2, 0)), Err(DENIED));
        manager.branch.branch -= 1;
        let mut bad = c(1, 2, 0);
        bad[88] = 1;
        assert_eq!(p.make(&manager, args, &bad), Err(INVALID));
        assert_eq!(p.make(&manager, args, &c(1, 1, 0)), Err(DENIED));
        let id = p.make(&manager, args, &c(1, 2, 0)).unwrap();
        assert_eq!(p.lookup(id), Err(STALE));
        p.finish(&manager, id, true).unwrap();
        assert_eq!(p.release(&manager, [0, PAGE, id, 1]), Err(BUSY));
        p.fenced(&manager, id).unwrap();
        assert_eq!(p.lookup(id), Err(STALE));
        assert_eq!(p.release(&manager, [0, PAGE, id, 2]), Err(STALE));
        let t = p.release(&manager, [0, PAGE, id, 1]).unwrap();
        assert_eq!(p.make(&manager, [0, PAGE, 1, 2], &c(1, 2, 0)), Err(BUSY));
        assert_eq!(p.drained(&manager, t), Ok(id));
        assert_eq!(p.drained(&manager, t), Err(STALE));
        assert_eq!(p.make(&manager, args, &c(1, 2, 0)), Err(STALE));
        p.make(&manager, [0, PAGE, 1, 2], &c(1, 2, 0)).unwrap();
    }
}
