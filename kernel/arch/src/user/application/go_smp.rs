//! Single-process, static Go profile. Keep the existing Target session and
//! use the ordinary Threads, Process.exit and Wait.word protocols.
pub(crate) fn session(handle: u64) -> bool {
    matches!(handle, 2 | 3 | 8)
}

pub(crate) fn allows(handle: u64, method: u64, cluster: bool) -> bool {
    // The existing node gateway still checks the device, buffers and peer.
    // Only Boot, TCP and Volume are needed by the TLS membership service.
    if cluster
        && handle == 43
        && matches!(method,
            4 | 5 | 0x101..=0x109 | 0x10b | 0x10c | 0x10f | 0x110 | 0x204..=0x206
        )
    {
        return true;
    }
    matches!(
        (handle, method),
        (2, 1..=5 | 9) | (3, 5) | (8, 7) | (43, 1..=3)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_boot_network_and_volume() {
        for method in [4, 5, 0x101, 0x105, 0x106, 0x10f, 0x110, 0x204, 0x205, 0x206] {
            assert!(allows(43, method, true));
            assert!(!allows(43, method, false));
        }
        for method in [6, 0x210, 0x231] {
            assert!(!allows(43, method, true));
        }
    }

    #[test]
    fn directory_matches_dispatch() {
        for h in 0..64 {
            assert_eq!(
                session(h) || h == 43,
                (0..256).any(|op| allows(h, op, false))
            );
        }
        for (h, op) in [(2, 1), (2, 2), (2, 3), (2, 9), (3, 5), (8, 7), (43, 1)] {
            assert!(allows(h, op, false));
        }
    }
}
