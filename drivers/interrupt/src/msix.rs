//! PCI MSI-X table and pending-bit-array discovery. This stage never sizes
//! a BAR, changes Command, enables a function or writes device memory.
//! The caller supplies translated memory BAR extents from the PCI provider.
type Result<T> = core::result::Result<T, &'static str>;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub bar: u8,
    pub pa: u64,
    pub bytes: u64,
}
impl Window {
    fn end(&self) -> u64 {
        self.pa + self.bytes
    }
    fn overlaps(self, other: Self) -> bool {
        self.pa < other.end() && other.pa < self.end()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Capability {
    pub offset: u8,
    pub vectors: u16,
    pub control: u16,
    pub table: Window,
    pub pending: Window,
}

fn section(
    encoded: u32,
    bytes: u64,
    bar: &mut impl FnMut(u8) -> Result<(u64, u64)>,
) -> Result<Window> {
    let index = (encoded & 7) as u8;
    if index >= 6 {
        return Err("invalid MSI-X BIR");
    }
    let (base, length) = bar(index)?;
    let offset = u64::from(encoded & !7);
    if base == 0
        || base % 8 != 0
        || !length.is_power_of_two()
        || base.checked_add(length).is_none()
        || offset + bytes > length
    {
        return Err("MSI-X outside memory BAR");
    }
    Ok(Window {
        bar: index,
        pa: base + offset,
        bytes,
    })
}

impl Capability {
    /// Decode the 12-byte capability at an offset already verified by the
    /// PCI capability walker. The walker must account for all three dwords.
    pub fn parse(
        config: &[u8; 256],
        offset: u8,
        mut bar: impl FnMut(u8) -> Result<(u64, u64)>,
    ) -> Result<Self> {
        let at = usize::from(offset);
        if !(64..=244).contains(&at) || at % 4 != 0 || config[at] != 0x11 {
            return Err("invalid MSI-X capability");
        }
        let control = u16::from_le_bytes([config[at + 2], config[at + 3]]);
        if control & 0x3800 != 0 {
            return Err("reserved MSI-X control");
        }
        let vectors = (control & 0x7ff) + 1;
        let word = |i| u32::from_le_bytes(config[i..i + 4].try_into().unwrap());
        let table = section(word(at + 4), 16 * u64::from(vectors), &mut bar)?;
        let pending = section(word(at + 8), 8 * u64::from(vectors).div_ceil(64), &mut bar)?;
        if table.overlaps(pending) {
            return Err("overlapping MSI-X table and PBA");
        }
        Ok(Self {
            offset,
            vectors,
            control,
            table,
            pending,
        })
    }

    /// Enforce page separation even when the device registers and the
    /// interrupt controller occupy different byte ranges in the same BAR.
    pub fn excludes_grant(&self, pa: u64, bytes: u64) -> bool {
        if bytes == 0 {
            return true;
        }
        let Some(end) = pa.checked_add(bytes) else {
            return false;
        };
        [self.table, self.pending]
            .iter()
            .all(|r| pa / 4096 >= r.end().div_ceil(4096) || r.pa / 4096 >= end.div_ceil(4096))
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Message {
    pub address: u64,
    pub data: u32,
}
impl Message {
    /// Physical destination, fixed delivery, edge triggered. The IDT owner
    /// reserves the vector first. Extended destinations require remapping.
    pub fn physical_cpu(madt: &[u64], apic: u64, vector: u8) -> Result<Self> {
        if madt.iter().filter(|&&v| v == apic).count() != 1
            || apic >= 255
            || !(33..=254).contains(&vector)
        {
            return Err("invalid MSI-X target");
        }
        Ok(Self {
            address: 0xfee0_0000 | (apic << 12),
            data: u32::from(vector),
        })
    }
}

/// A kernel-only mapping of one disabled MSI-X function. Its implementation
/// uses PCI config words and 32-bit table accesses with readback ordering.
pub trait Registers {
    fn control(&self) -> u16;
    fn set_control(&self, value: u16);
    fn entry(&self, index: u16, word: u8) -> u32;
    fn set_entry(&self, index: u16, word: u8, value: u32);
    fn pending(&self, index: u16) -> bool;
    fn any_pending(&self, vectors: u16) -> bool {
        (0..vectors).any(|i| self.pending(i))
    }
}

/// Read each PBA dword at most once. Padding above the last vector has
/// no destination and must not change the per-vector admission decision.
pub fn pending_dwords(vectors: u16, mut read: impl FnMut(u16) -> u32) -> bool {
    (0..vectors.div_ceil(32)).any(|word| {
        let valid = (vectors - word * 32).min(32);
        read(word) & (u32::MAX >> (32 - valid)) != 0
    })
}

const ENABLE: u16 = 1 << 15;
const MASK: u16 = 1 << 14;

pub struct Route<R: Registers> {
    regs: R,
    saved: [u32; 4],
    control: u16,
    index: u16,
}
impl<R: Registers> Route<R> {
    /// Require an unowned function with all vectors masked. The device
    /// owner selects its queue and verifies the vector before unmasking.
    pub fn prepare(regs: R, cap: &Capability, index: u16, msg: Message) -> Result<Self> {
        let control = regs.control();
        if control != cap.control
            || control & ENABLE != 0
            || index >= cap.vectors
            || cap.vectors != (control & 0x7ff) + 1
        {
            return Err("MSI-X function busy or changed");
        }
        if (0..cap.vectors).any(|i| regs.entry(i, 3) & 1 == 0) || regs.any_pending(cap.vectors) {
            return Err("MSI-X not quiescent");
        }
        let saved = core::array::from_fn(|i| regs.entry(index, i as u8));
        let r = Self {
            regs,
            saved,
            control,
            index,
        };
        let masked = control | ENABLE | MASK;
        r.regs.set_control(masked);
        if r.regs.control() != masked {
            return Err("MSI-X function mask failed");
        }
        let words = [msg.address as u32, (msg.address >> 32) as u32, msg.data];
        for (offset, w) in words.into_iter().enumerate() {
            r.regs.set_entry(index, offset as u8, w);
        }
        if words
            .into_iter()
            .enumerate()
            .any(|(i, w)| r.regs.entry(index, i as u8) != w)
        {
            return Err("MSI-X message write failed");
        }
        Ok(r)
    }
    /// Original entry retained for the caller's post-drop readback.
    pub fn saved_entry(&self) -> [u32; 4] {
        self.saved
    }
    pub fn unmask(&mut self, queue_vector: u16) -> Result<()> {
        if queue_vector != self.index
            || self.regs.control() != (self.control | MASK | ENABLE)
            || self.regs.pending(self.index)
        {
            return Err("MSI-X queue binding changed");
        }
        self.regs.set_entry(self.index, 3, self.saved[3] & !1);
        if self.regs.entry(self.index, 3) & 1 != 0 {
            return Err("MSI-X vector still masked");
        }
        let active = (self.control | ENABLE) & !MASK;
        self.regs.set_control(active);
        if self.regs.control() != active {
            return Err("MSI-X still masked");
        }
        Ok(())
    }
    /// The caller must stop submissions, quiesce DMA, drain the vector
    /// and detach its queue before dropping the route.
    pub fn mask(&mut self) -> Result<()> {
        let masked = self.control | MASK | ENABLE;
        self.regs.set_control(masked);
        let control = self.regs.control();
        self.regs.set_entry(self.index, 3, self.saved[3] | 1);
        if self.regs.entry(self.index, 3) & 1 == 0 || control != masked {
            return Err("MSI-X mask not confirmed");
        }
        Ok(())
    }
}
impl<R: Registers> Drop for Route<R> {
    fn drop(&mut self) {
        if self.mask().is_err() {
            return;
        }
        for word in 0..3 {
            self.regs
                .set_entry(self.index, word, self.saved[word as usize]);
        }
        let _ = self.regs.entry(self.index, 2);
        self.regs.set_control(self.control);
        let _ = self.regs.control();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(n: u16, table: u32, pba: u32) -> Result<Capability> {
        let mut c = [0u8; 256];
        c[64] = 0x11;
        c[66..68].copy_from_slice(&(n - 1).to_le_bytes());
        c[68..72].copy_from_slice(&table.to_le_bytes());
        c[72..76].copy_from_slice(&pba.to_le_bytes());
        Capability::parse(&c, 64, |b| match b {
            1 => Ok((0x40000, 0x10000)),
            4 => Ok((0x10000, 0x1000)),
            _ => Err("not memory"),
        })
    }
    #[test]
    fn pba_word_boundaries() {
        for n in [1u16, 2, 31, 32, 33, 63, 64, 65, 2047, 2048] {
            let mut reads = 0;
            assert!(!pending_dwords(n, |word| {
                assert_eq!(word, reads);
                reads += 1;
                // Only reserved bits in the last dword are set.
                u32::MAX.checked_shl(u32::from(n - word * 32)).unwrap_or(0)
            }));
            assert_eq!(reads, n.div_ceil(32));
            for bit in 0..n {
                assert!(pending_dwords(n, |word| {
                    if word == bit / 32 { 1 << (bit % 32) } else { 0 }
                }));
            }
        }
    }
    #[test]
    fn split_bars() {
        for n in [1, 64, 65, 2048] {
            let c = parse(n, 1, 4).unwrap();
            assert_eq!(c.table.bytes, 16 * u64::from(n));
            assert_eq!(c.pending.bytes, 8 * u64::from(n).div_ceil(64));
            assert!(!c.excludes_grant(0x10040, 4));
            assert!(!c.excludes_grant(0x3ffff, 2));
            assert!(c.excludes_grant(0x3ffff, 1));
            assert!(!c.excludes_grant(u64::MAX, 2));
        }
    }
    #[test]
    fn reject_overlaps_and_invalid_offsets() {
        for (table, pba) in [(1, 1), (1, 9), (1, 6), (2, 4), (1, 0x1004), (0xfff9, 4)] {
            assert!(parse(1, table, pba).is_err())
        }
        assert!(parse(1, 1, 17).is_ok());
    }
    #[test]
    fn madt_destination() {
        assert_eq!(
            Message::physical_cpu(&[7, 1], 7, 57),
            Ok(Message {
                address: 0xfee07000,
                data: 57
            })
        );
        assert_eq!(Message::physical_cpu(&[7, 1], 1, 226).unwrap().address, 0xfee01000);
        for (cpu, vector) in [(7, 32), (7, 255), (255, 33), (501, 33), (2, 33)] {
            assert!(Message::physical_cpu(&[7, 255, 501], cpu, vector).is_err())
        }
        assert!(Message::physical_cpu(&[1, 1], 1, 42).is_err())
    }

    use core::cell::Cell;
    struct Mock {
        control: Cell<u16>,
        words: [Cell<u32>; 8],
        pending: Cell<bool>,
    }
    impl Registers for &Mock {
        fn control(&self) -> u16 {
            self.control.get()
        }
        fn set_control(&self, v: u16) {
            if v & ENABLE != 0 && v & MASK == 0 {
                assert_eq!(self.entry(0, 3) & 1, 0);
                assert_eq!(self.entry(1, 3) & 1, 1);
            }
            self.control.set(v)
        }
        fn entry(&self, i: u16, w: u8) -> u32 {
            self.words[usize::from(i) * 4 + usize::from(w)].get()
        }
        fn set_entry(&self, i: u16, w: u8, v: u32) {
            assert_ne!(self.control() & MASK, 0);
            if w != 3 {
                assert_eq!(self.entry(i, 3) & 1, 1)
            }
            self.words[usize::from(i) * 4 + usize::from(w)].set(v)
        }
        fn pending(&self, _: u16) -> bool {
            self.pending.get()
        }
    }
    #[test]
    fn masked_binding_and_return() {
        let regs = Mock {
            control: Cell::new(1),
            words: [0, 0, 0, 1, 0, 0, 0, 1].map(Cell::new),
            pending: Cell::new(false),
        };
        let cap = parse(2, 1, 4).unwrap();
        let message = Message::physical_cpu(&[7], 7, 61).unwrap();
        let mut route = Route::prepare(&regs, &cap, 0, message).unwrap();
        assert_eq!(route.saved_entry(), [0, 0, 0, 1]);
        assert_eq!((&regs).control(), ENABLE | MASK | 1);
        assert!(route.unmask(1).is_err());
        assert_eq!((&regs).entry(0, 3), 1);
        route.unmask(0).unwrap();
        assert_eq!((&regs).control(), ENABLE | 1);
        assert_eq!((&regs).entry(0, 0), 0xfee07000);
        assert_eq!((&regs).entry(0, 2), 61);
        assert!(Route::prepare(&regs, &cap, 0, message).is_err());
        route.mask().unwrap();
        drop(route);
        assert_eq!((&regs).control(), 1);
        assert_eq!((&regs).entry(0, 0), 0);
        assert_eq!((&regs).entry(0, 2), 0);
        (&regs).pending.set(true);
        assert!(Route::prepare(&regs, &cap, 0, message).is_err());
        (&regs).pending.set(false);
        (&regs).words[7].set(0);
        assert!(Route::prepare(&regs, &cap, 0, message).is_err());
    }
}
