//! Bootstrap translations. All table reads and writes use bounded indices
//! into the private BootTables allocation. No direct map is assumed.

use crate::memory::{EXECUTE, MMIO, MODULE, MODULE_FLAGS, READ, Region, WRITE};
use crate::platform::Isa;
use crate::{PAGE, Result};

const ENTRIES: usize = 512;
const ARM_PA: u64 = 0x0000_ffff_ffff_f000;

struct Tables<'a> {
    isa: Isa,
    pa: u64,
    next: usize,
    words: &'a mut [u64],
}

impl Tables<'_> {
    fn allocate(&mut self) -> Result<usize> {
        let at = self.next;
        self.next += ENTRIES;
        if self.next > self.words.len() {
            return Err("out of bootstrap page tables");
        }
        Ok(at)
    }

    fn table_descriptor(&self, index: usize) -> u64 {
        let pa = self.pa + index as u64 * 8;
        match self.isa {
            Isa::X86_64 | Isa::Arm64 => pa | 3,
            Isa::Riscv64 => (pa >> 2) | 1,
            Isa::Loongarch64 => pa,
        }
    }

    fn table_index(&self, pte: u64) -> Result<usize> {
        let pa = match self.isa {
            Isa::X86_64 if pte & 0x83 == 3 => pte & ARM_PA,
            Isa::Arm64 if pte & 3 == 3 => pte & ARM_PA,
            Isa::Loongarch64 if pte & !ARM_PA == 0 => pte,
            Isa::Riscv64 if pte & 15 == 1 => (pte & !0x3ff) << 2,
            _ => return Err("invalid bootstrap table type"),
        };
        let index = pa.checked_sub(self.pa).ok_or("invalid table base")? as usize / 8;
        if index >= self.next {
            return Err("table outside bootstrap pool");
        }
        Ok(index)
    }

    fn leaf(&self, pa: u64, region: &Region) -> u64 {
        match self.isa {
            Isa::Loongarch64 => {
                // EntryLo: V, PLV0, D on writable pages, NX on non-code.
                let mut pte = pa | 1;
                if region.kind != MMIO {
                    pte |= 1 << 4;
                }
                if region.flags & EXECUTE == 0 {
                    pte |= 1 << 62;
                }
                if region.flags & WRITE != 0 {
                    pte |= 2;
                }
                pte
            }
            Isa::X86_64 => {
                // Long-mode 4 KiB supervisor leaf. PAT index 3 is UC.
                let mut pte = pa | 1;
                if region.kind == MMIO {
                    pte |= 0x18;
                }
                if region.flags & EXECUTE == 0 {
                    pte |= 1 << 63;
                }
                if region.flags & WRITE != 0 {
                    pte |= 2;
                }
                pte
            }
            // Sv39. Supervisor-only with A and D pre-set. The platform PMA
            // distinguishes I/O. Do not require the optional Svpbmt extension.
            Isa::Riscv64 => (pa >> 2) | (u64::from(region.flags & 7) << 1) | 0xc1,
            Isa::Arm64 => {
                // AF, UXN and EL1-only. Use the same MAIR indices as the HAL.
                let mut pte = pa | 3 | (1 << 10) | (1 << 54);
                if region.kind == MMIO {
                    pte |= (1 << 2) | (2 << 8); // Device-nGnRE, outer shareable
                } else {
                    pte |= 3 << 8; // Normal WB, inner shareable
                }
                if region.flags & EXECUTE == 0 {
                    pte |= 1 << 53;
                }
                if region.flags & WRITE == 0 {
                    pte |= 1 << 7;
                }
                pte
            }
        }
    }

    fn map(&mut self, region: &Region) -> Result<()> {
        let va_end = region.va.checked_add(region.bytes).ok_or("VA overflow")?;
        let pa_end = region.pa.checked_add(region.bytes).ok_or("PA overflow")?;
        let top = self.isa.va_bits() - 9;
        let is_high = region.va >= u64::MAX << (self.isa.va_bits() - 1);
        let valid_flags = if region.kind == MODULE {
            region.flags == MODULE_FLAGS
        } else {
            matches!(region.flags, READ | 3 | 5)
        };
        if region.va == 0
            || region.bytes == 0
            || (region.va | region.pa | region.bytes) & (PAGE - 1) != 0
            || !valid_flags
            || (!is_high && va_end > 1u64 << (self.isa.va_bits() - 1))
            || pa_end > 1u64 << 48
        {
            return Err("invalid bootstrap mapping");
        }
        let root = if matches!(self.isa, Isa::Arm64 | Isa::Loongarch64) && !is_high {
            ENTRIES
        } else {
            0
        };
        let mut va = region.va;
        while va < va_end {
            let mut table = root;
            let mut shift = top;
            while shift > 12 {
                let slot = table + ((va >> shift) & 511) as usize;
                let pte = self.words[slot];
                table = if pte == 0 {
                    let index = self.allocate()?;
                    self.words[slot] = self.table_descriptor(index);
                    index
                } else {
                    self.table_index(pte)?
                };
                shift -= 9;
            }
            let slot = table + ((va >> 12) & 511) as usize;
            if self.words[slot] != 0 {
                return Err("duplicate virtual page");
            }
            self.words[slot] = self.leaf(region.pa + (va - region.va), region);
            va += PAGE;
        }
        Ok(())
    }
}

/// The high root occupies page zero. AArch64 also reserves page one for
/// TTBR0_EL1. Its only mapping is the temporary identity trampoline.
pub fn build(isa: Isa, root_pa: u64, storage: &mut [u8], regions: &[Region]) -> Result<()> {
    if !root_pa.is_multiple_of(PAGE)
        || !storage.len().is_multiple_of(PAGE as usize)
        || root_pa
            .checked_add(storage.len() as u64)
            .is_none_or(|end| end > 1u64 << 48)
    {
        return Err("invalid bootstrap table storage");
    }
    storage.fill(0);
    let words = bytemuck::try_cast_slice_mut(storage).map_err(|_| "misaligned table storage")?;
    let mut tables = Tables {
        isa,
        pa: root_pa,
        next: 0,
        words,
    };
    tables.allocate()?;
    if matches!(isa, Isa::Arm64 | Isa::Loongarch64) {
        tables.allocate()?;
    }
    for region in regions {
        if region.kind==crate::memory::DEFERRED {
            if region.va!=0 || region.flags!=0{return Err("deferred mapping");}
            continue;
        }
        tables.map(region)?;
    }
    Ok(())
}
