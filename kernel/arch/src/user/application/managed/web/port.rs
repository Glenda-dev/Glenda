//! The forwarding controller may observe low descriptors only for a live
//! request. Port.Query uses the business Op. Only a waiting Take needs to
//! drive the same progress scan, under its own Op and output grant.
pub(crate) fn live(wanted: u64, ticket: u64, consumed: bool, local: bool) -> bool {
    wanted != 0 && ticket == wanted && consumed && !local
}

pub(crate) fn observes(p: &[u64; 32]) -> bool {
    if p[1] != 3
        || !(1..=64).contains(&p[2])
        || p[6] != 0x20000 + p[2]
        || p[7] != (2 << 56 | 1)
        || !(1..(1 << 54)).contains(&p[8])
    {
        return false;
    }
    match (p[4], p[5]) {
        (7, 24) => true,
        (1, 48) => p[9] == 0 && p[10] != 0 && p[11] == 48,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_wrong_ticket_or_unavailable_call() {
        assert!(live(40, 40, true, false));
        assert!(!live(39, 40, true, false));
        assert!(!live(41, 40, true, false));
        assert!(!live(0, 0, true, false));
        assert!(!live(40, 40, false, false));
        assert!(!live(40, 40, true, true));
    }

    #[test]
    fn only_own_query_or_waiting_take() {
        let mut p = [0; 32];
        p[1] = 3;
        p[2] = 5;
        p[4..12].copy_from_slice(&[1, 48, 0x20005, 2 << 56 | 1, 99, 0, 1234, 48]);
        assert!(observes(&p));
        p[10] = u64::MAX;
        assert!(observes(&p));
        for (index, value) in [
            (1, 2),
            (2, 6),
            (2, u64::MAX),
            (4, 3),
            (4, 7),
            (5, 24),
            (6, 0x20006),
            (7, 1),
            (8, 0),
            (8, 1 << 54),
            (9, 1),
            (10, 0),
            (11, 64),
            (11, (1 << 32) | 48),
        ] {
            let mut bad = p;
            bad[index] = value;
            assert!(!observes(&bad), "field {index}");
        }
        p[4] = 7;
        p[5] = 24;
        p[9..].fill(0);
        assert!(observes(&p));
        p[6] -= 1;
        assert!(!observes(&p));
    }
}
