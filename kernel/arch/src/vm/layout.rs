//! Physical layout within one pinned FreeRAM grant. Keep the small preset
//! byte-for-byte, including the original virtual addresses. The large
//! windows are in the common canonical kernel half of Sv39 and AArch64.

const M: u64 = 1 << 20;
const G: u64 = 1 << 30;
const ALIGN: u64 = 2 * M;
pub const SMALL: u64 = 256 * M;
/// The ext4 profile uses complete pairs of 32768 4-KiB blocks.
/// A single descriptor block covers at most 64 such groups.
pub fn large_volume(bytes: u64) -> bool {
    (2 * SMALL..=8 * G).contains(&bytes) && bytes.is_multiple_of(SMALL)
}
pub const LARGE_META: u64 = 32 * M;
pub const ALLOCATOR: u64 = 0xffff_ffe0_0000_0000;
const _: () = assert!(ALLOCATOR >= 0xffff_ffc0_0000_0000);
const LARGE_VOLUME: u64 = 0xffff_fff0_0000_0000;
const LARGE_WINDOW: u64 = 0xffff_fff8_0000_0000;
const SMALL_VOLUME: u64 = 0xffff_ffff_a000_0000;
const SMALL_WINDOW: u64 = 0xffff_ffff_c000_0000;

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub start: u64,
    pub volume: u64,
    pub volume_va: u64,
    pub code: u64,
    pub tables: u64,
    pub loan: u64,
    pub metadata: u64,
    pub window: u64,
    pub frames: u64,
    pub extra: u64,
}

impl Layout {
    pub fn new(base: u64, bytes: u64, volume: u64) -> Result<Self, &'static str> {
        let start = base
            .checked_next_multiple_of(ALIGN)
            .ok_or("arena alignment")?;
        let end = base
            .checked_add(bytes)
            .filter(|&v| v <= 1 << 48)
            .ok_or("arena PA")?;
        let large = volume != SMALL;
        if large && !large_volume(volume) {
            return Err("root device capacity");
        }
        // Code [0,64), banks [64,80), tables, then 16 MiB for loan,
        // bitmap, counter and DMA queue. Only the large preset needs an
        // external memory-service free stack and generation array.
        let code = start + volume;
        let tables = code + 80 * M;
        let loan = tables + if large { 128 * M } else { 32 * M };
        let metadata = loan + 16 * M + if large { LARGE_META } else { 0 };
        let frames = metadata + if large { LARGE_META } else { ALIGN };
        let available = end
            .checked_sub(frames + 32 * M)
            .ok_or("resident arena capacity")?;
        let user = if large {
            (available & !(ALIGN - 1)).min(8 * G)
        } else {
            126 * M
        };
        if user > available || (large && user < 512 * M) {
            return Err("resident arena capacity");
        }
        let extra = frames + user;
        Ok(Self {
            start,
            volume,
            code,
            tables,
            loan,
            metadata,
            frames,
            extra,
            volume_va: if large { LARGE_VOLUME } else { SMALL_VOLUME },
            window: if large { LARGE_WINDOW } else { SMALL_WINDOW },
        })
    }

    /// A short grant cannot fund the hinted volume. When the negotiated
    /// capacity is valid but cannot fit, report the grant shortage during
    /// normal device teardown. Never start I/O on a mismatched volume.
    pub fn check_capacity(&self, grant: u64, reported: i64) -> Result<(), &'static str> {
        if reported == self.volume as i64 {
            return Ok(());
        }
        if self.volume == SMALL
            && large_volume(reported as u64)
            && Self::new(self.start, grant, reported as u64).is_err()
        {
            return Err("resident arena capacity");
        }
        Err("root device capacity")
    }

    pub fn end(self) -> u64 {
        self.extra + 32 * M
    }

    pub fn user(self) -> u64 {
        self.extra - self.frames
    }

    pub fn bitmap(self) -> u64 {
        self.volume / (4096 * 8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguish_fragmented_ram_from_a_wrong_disk() {
        let layout = Layout::new(G, 2 * G, SMALL).unwrap();
        assert_eq!(layout.check_capacity(2 * G, SMALL as i64), Ok(()));
        for size in (2..=32).map(|pairs| pairs * SMALL) {
            let minimum = size + 832 * M;
            assert_eq!(Layout::new(G, minimum, size).unwrap().user(), 512 * M);
            assert!(Layout::new(G + 4096, minimum, size).is_err());
            assert!(Layout::new(G + 4096, minimum + ALIGN, size).is_ok());
            assert_eq!(
                layout.check_capacity(minimum - 1, size as i64),
                Err("resident arena capacity")
            );
            assert_eq!(
                layout.check_capacity(minimum, size as i64),
                Err("root device capacity")
            );
        }
        for size in [-1, 0, SMALL as i64 - 4096, (5 * G + 4096) as i64] {
            assert_eq!(
                layout.check_capacity(2 * G, size),
                Err("root device capacity")
            );
        }
    }

    #[test]
    fn original() {
        let p = Layout::new(0, 544 * M, SMALL).unwrap();
        assert_eq!(
            [
                p.code,
                p.tables,
                p.loan,
                p.metadata,
                p.frames,
                p.extra,
                p.end()
            ],
            [256, 336, 368, 384, 386, 512, 544].map(|n| n * M)
        );
        assert_eq!(p.user(), 126 * M);
        assert_eq!(p.bitmap(), 8192);
        assert!(Layout::new(4096, 544 * M, SMALL).is_err());
    }

    #[test]
    fn wide_dma_and_aliases() {
        for root in (2..=32).map(|pairs| pairs * SMALL) {
            for base in [G + 4096, 4 * G, 8 * G] {
                let p = Layout::new(base, root + 4 * G, root).unwrap();
                assert_eq!(p.volume, root);
                assert_eq!(p.start % ALIGN, 0);
                assert_eq!(p.loan - p.tables, 128 * M);
                assert_eq!(p.metadata - p.loan, 48 * M);
                assert_eq!(p.end(), base + root + 4 * G - base % ALIGN);
                assert_eq!(p.end() - p.start, root + 320 * M + p.user());
                assert!(p.bitmap() + 4096 < 4 * M);
                assert!(ALLOCATOR + LARGE_META <= p.volume_va);
                assert!(p.volume_va + root <= p.window);
                assert!(p.window + LARGE_META + p.user() < 0xffff_ffff_8000_0000);
            }
        }
        assert_eq!(Layout::new(G, 20 * G, 8 * G).unwrap().user(), 8 * G);
        for (base, bytes, volume) in [
            (G, G, 8 * G),
            (0, 16 * G, 640 * M),
            (0, 16 * G, 3 * G - 1),
            (0, 16 * G, 8 * G + SMALL),
            (u64::MAX, 1, SMALL),
            (1 << 48, G, SMALL),
        ] {
            assert!(Layout::new(base, bytes, volume).is_err());
        }
    }
}
