//! Optional private GHW1 tail. Each logical CPU has a PLIC context number
//! plus one. Zero means unavailable. No arithmetic on hart IDs is valid.
use super::{Inventory, LIMIT, Plic, Region, Result};

pub(super) const VERSION: u64 = 0x1_31585047; // GPX1, version 1
pub const END: u64 = LIMIT + 256 * 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contexts(pub [u16; 256]);
impl Default for Contexts {
    fn default() -> Self {
        Self([0; 256])
    }
}

impl Inventory {
    pub(super) fn check_contexts(&self) -> Result<()> {
        let slots = &self.contexts.0;
        if slots[0] == 0 {
            return if slots.iter().any(|&v| v != 0) {
                Err("missing boot context")
            } else {
                Ok(())
            };
        }
        let p = self.plic.ok_or("missing PLIC")?;
        let first = u64::from(slots[0] - 1);
        if p.priority.pa.checked_add(0x2000 + 128 * first) != Some(p.enable.pa)
            || p.priority.pa.checked_add(0x200000 + 4096 * first) != Some(p.context.pa)
        {
            return Err("wrong initial PLIC context");
        }
        for (i, &id) in slots.iter().enumerate() {
            if id != 0
                && (id > 15872
                    || slots[..i].contains(&id)
                    || p.priority
                        .pa
                        .checked_add(0x200000 + 4096 * u64::from(id))
                        .is_none())
            {
                return Err("invalid PLIC context table");
            }
        }
        Ok(())
    }

    /// Only the enable word bank and supervisor threshold/claim pair are
    /// authorized. Enable pages can be shared; threshold pages cannot.
    pub fn controller(&self, index: usize, hart: u64) -> Option<Plic> {
        let p = self.plic?;
        if index == 0 {
            return (p.hart == hart).then_some(p);
        }
        let slots = &self.contexts.0;
        let n = u64::from(slots.get(index)?.checked_sub(1)?);
        let bank = slots[..=index]
            .iter()
            .position(|&v| v != 0 && u64::from(v - 1) / 32 == n / 32)?;
        let va = if bank == 0 {
            p.enable.va & !4095
        } else {
            LIMIT + 8192 * bank as u64
        };
        Some(Plic {
            hart,
            enable: Region {
                pa: p.priority.pa.checked_add(0x2000 + n * 128)?,
                va: va + 128 * (n % 32),
                bytes: 128,
            },
            context: Region {
                pa: p.priority.pa.checked_add(0x200000 + n * 4096)?,
                va: LIMIT + 8192 * index as u64 + 4096,
                bytes: 8,
            },
            ..p
        })
    }

    pub fn extra_context_pages(&self) -> impl Iterator<Item = Region> + '_ {
        (1..256usize).flat_map(|index| {
            let p = self.controller(index, 0);
            let va = LIMIT + 8192 * index as u64;
            p.into_iter().flat_map(move |p| {
                [p.enable, p.context]
                    .into_iter()
                    .filter(move |r| r.va >= va)
                    .map(|r| Region {
                        pa: r.pa & !4095,
                        va: r.va & !4095,
                        bytes: 4096,
                    })
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{APERTURE, Console, UART_16550};

    #[test]
    fn boot_only_and_sparse_context_extension() {
        let mut inv = Inventory {
            console: Console {
                kind: UART_16550,
                width: 1,
                shift: 0,
                address: 0x10000000,
            },
            plic: Some(Plic {
                priority: Region {
                    pa: 0xc000000,
                    va: APERTURE,
                    bytes: 4096,
                },
                enable: Region {
                    pa: 0xc002080,
                    va: APERTURE + 4096 + 128,
                    bytes: 128,
                },
                context: Region {
                    pa: 0xc201000,
                    va: APERTURE + 8192,
                    bytes: 8,
                },
                ndev: 95,
                hart: 17,
            }),
            ..Inventory::default()
        };
        let mut page = [0; 4096];
        inv.encode(7, &mut page).unwrap();
        let old = Inventory::decode(7, &page).unwrap();
        assert_eq!(old.controller(0, 17), inv.plic);
        assert!(old.controller(0, 0).is_none());
        assert!(old.controller(1, 43).is_none());
        let legacy = page;
        inv.contexts.0[..5].copy_from_slice(&[2, 4, 0, 34, 36]);
        inv.encode(7, &mut page).unwrap();
        let ext = Inventory::decode(7, &page).unwrap();
        assert_eq!(ext.contexts, inv.contexts);
        assert_eq!(ext.extra_context_pages().count(), 4);
        assert!(ext.controller(2, 5).is_none());
        assert!(ext.controller(256, 5).is_none());
        assert_eq!(
            ext.controller(1, 43).unwrap().enable.va,
            APERTURE + 4096 + 384
        );
        assert_eq!(
            ext.controller(4, 55).unwrap().enable.va,
            LIMIT + 3 * 8192 + 384
        );
        let offset = page
            .windows(8)
            .position(|s| s == VERSION.to_le_bytes())
            .unwrap();
        assert_eq!(&legacy[..offset], &page[..offset]);
        for version in [0, VERSION + 1] {
            let mut bad = page;
            bad[offset..offset + 8].copy_from_slice(&version.to_le_bytes());
            assert!(Inventory::decode(7, &bad).is_err());
        }
        for (index, value) in [(0, 0), (0, 1), (1, 2), (2, 15873)] {
            let mut bad = page;
            let start = offset + 8 + index * 2;
            bad[start..start + 2].copy_from_slice(&(value as u16).to_le_bytes());
            assert!(Inventory::decode(7, &bad).is_err());
        }
        inv.plic.as_mut().unwrap().priority.pa += 1;
        assert!(inv.encode(7, &mut page).is_err());
    }
}
