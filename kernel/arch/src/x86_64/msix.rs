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
pub(super) fn read<T: Copy>(addr: u64) -> T {
    // SAFETY: All calls use naturally aligned offsets in the validated
    // private device windows or the permanently pinned queue page.
    unsafe { (addr as *const T).read_volatile() }
}
pub(super) fn write<T>(addr: u64, value: T) {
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
