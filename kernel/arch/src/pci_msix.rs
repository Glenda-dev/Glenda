//! Private ECAM and MSI-X views shared by the two PCI route owners.
use glenda_boot_options::hardware::{Device, Msix, PCI, Region};
use glenda_core::boot::{BootInfo, MMIO};
use glenda_interrupt::msix::{Capability, Registers, Window};
type Result<T> = core::result::Result<T, &'static str>;
pub(crate) struct Resources {
    pub cap: Capability,
    pub config: Region,
    pub table: Region,
    pub pending: Region,
    pub bdf: u32,
    words: [u32; 2],
}
pub(crate) fn read<T: Copy>(addr: u64) -> T {
    // SAFETY: All calls use naturally aligned offsets in the validated
    // private device windows or the permanently pinned queue page.
    unsafe { (addr as *const T).read_volatile() }
}
pub(crate) fn write<T>(addr: u64, value: T) {
    // SAFETY: As above. No other CPU or module owns these registers.
    unsafe { (addr as *mut T).write_volatile(value) }
}
impl Registers for &Resources {
    fn control(&self) -> u16 {
        read(self.config.va + u64::from(self.cap.offset) + 2)
    }
    fn set_control(&self, v: u16) {
        write(self.config.va + u64::from(self.cap.offset) + 2, v)
    }
    fn entry(&self, i: u16, w: u8) -> u32 {
        read(self.table.va + u64::from(i) * 16 + u64::from(w) * 4)
    }
    fn set_entry(&self, i: u16, w: u8, v: u32) {
        write(self.table.va + u64::from(i) * 16 + u64::from(w) * 4, v)
    }
    fn any_pending(&self, vectors: u16) -> bool {
        glenda_interrupt::msix::pending_dwords(vectors, |word| {
            read(self.pending.va + u64::from(word) * 4)
        })
    }
    fn pending(&self, i: u16) -> bool {
        read::<u32>(self.pending.va + u64::from(i / 32) * 4) & (1 << (i % 32)) != 0
    }
}
impl From<Msix> for Resources {
    fn from(x: Msix) -> Self {
        let section = |r: Region, word: u32| Window {
            pa: r.pa,
            bytes: r.bytes,
            bar: (word & 7) as u8,
        };
        Self {
            config: x.config,
            table: x.table,
            pending: x.pending,
            bdf: x.bdf,
            cap: Capability {
                offset: x.offset,
                vectors: (x.control & 0x7ff) + 1,
                control: x.control,
                table: section(x.table, x.table_word),
                pending: section(x.pending, x.pending_word),
            },
            words: [x.table_word, x.pending_word],
        }
    }
}

impl Resources {
    pub(crate) fn verify(&self, boot: &BootInfo<'_>, dev: &Device, id: u16) -> Result<()> {
        dev.check()?;
        if dev.bdf != self.bdf
            || dev.transport != PCI
            || dev.id != id
            || !matches!(id, 2 | 4)
            || self.cap.table.pa != self.table.pa
            || self.cap.pending.pa != self.pending.pa
            || self.config.bytes != 4096
            || self.config.va % 4096 != 0
            || self.table.bytes != 16 * u64::from(self.cap.vectors)
            || self.pending.bytes != 8 * u64::from(self.cap.vectors).div_ceil(64)
            || self.table.va % 8 != 0
            || self.pending.va % 8 != 0
            || !(64..=244).contains(&self.cap.offset)
            || self.cap.offset % 4 != 0
        {
            return Err("invalid PCI MSI-X resources");
        }
        for r in [self.config, self.table, self.pending] {
            if !boot.memory().any(|m| {
                m.kind == MMIO
                    && m.flags == 3
                    && m.attr == 2
                    && m.va <= r.va
                    && r.va
                        .checked_add(r.bytes)
                        .is_some_and(|end| end <= m.va + m.bytes)
                    && m.pa + (r.va - m.va) == r.pa
            }) {
                return Err("unmapped PCI MSI-X resources");
            }
        }
        if read::<u32>(self.config.va) != (0x10401af4 | (u32::from(id) << 16))
            || read::<u16>(self.config.va + 4) & 6 != 6
            || read::<u8>(self.config.va + u64::from(self.cap.offset)) != 0x11
            || self.control() != self.cap.control
            || read::<u32>(self.config.va + u64::from(self.cap.offset) + 4) != self.words[0]
            || read::<u32>(self.config.va + u64::from(self.cap.offset) + 8) != self.words[1]
        {
            return Err("PCI identity changed");
        }
        Ok(())
    }
}

use glenda_interrupt::msix::{Message, Route};
pub(crate) struct Line<'a> {
    route: Route<&'a Resources>,
    saved: [u32; 4],
}
fn get(c: u64, offset: u64) -> u16 {
    // SAFETY: validated, naturally aligned common configuration words.
    unsafe { ((c + offset) as *const u16).read_volatile() }
}
fn assign(c: u64, value: u16) -> u16 {
    // SAFETY: common configuration offset 26 is queue_msix_vector.
    unsafe { ((c + 26) as *mut u16).write_volatile(value) }
    get(c, 26)
}
pub(crate) fn bind(common: u64, regs: &Resources, message: Message) -> Result<Line<'_>> {
    let c = common;
    if get(c, 22) != 0 || get(c, 28) != 1 || get(c, 26) != 0xffff || get(c, 16) != 0xffff {
        return Err("block queue busy");
    }
    let mut route = Route::prepare(regs, &regs.cap, 0, message)?;
    let saved = route.saved_entry();
    route.unmask(assign(c, 0))?;
    Ok(Line { route, saved })
}
impl Line<'_> {
    pub(crate) fn drain(mut self, common: u64, regs: &Resources) -> Result<()> {
        self.route.mask()?;
        if get(common, 22) != 0 || assign(common, 0xffff) != 0xffff {
            return Err("block vector release");
        }
        drop(self.route);

        if regs.control() != regs.cap.control
            || (0..4).any(|i| regs.entry(0, i) != self.saved[i as usize])
            || regs.any_pending(regs.cap.vectors)
        {
            return Err("block MSI-X retirement");
        }
        Ok(())
    }
}
