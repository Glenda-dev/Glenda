//! Compare the actual resident capacity index with a slow scheduler model.
const MAX_CPUS: usize = 256;
#[path = "../../kernel/arch/src/resident/parallel/capacity.rs"]
mod capacity;
use capacity::Capacity;

#[test]
fn supplemental_selection_rotates_once_and_only_after_an_issue() {
    for ids in [[0, 1, 2], [63, 129, 255]] {
        let mut online = [0; 4];
        for i in ids {
            online[i / 64] |= 1 << (i % 64);
        }
        let mut slots = Capacity::new(online, 3, 2);
        let mut issued = Vec::new();
        for _ in 0..3 {
            let first = slots.choose(None, false).unwrap();
            slots.reserve(first).unwrap();
            // An unsuccessful first pass leaves the same destination.
            let probe = slots.probe(None);
            let second = slots.probe(None).unwrap();
            assert_eq!(probe, Some(second));
            slots.reserve(second).unwrap();
            slots.selected(second);
            issued.extend([first, second]);
            slots.collect(first).unwrap();
            slots.collect(second).unwrap();
        }
        assert_eq!(issued, ids.repeat(2));
        assert_eq!(slots.probe(None), Some(ids[0]));
        // A real affinity override, unlike a probe, advances the cursor.
        slots.reserve(ids[1]).unwrap();
        slots.selected(ids[1]);
        assert_eq!(slots.probe(None), Some(ids[2]));
        assert_eq!(slots.probe(Some(ids[2])), Some(ids[0]));
    }
}

#[test]
fn sparse_round_robin_and_withdrawal() {
    let mut slots = Capacity::new([1 << 63, 1, 0, 1 << 63], 3, 2);
    for id in [63, 64, 255, 63, 64, 255] {
        assert_eq!(slots.choose(None, false), Some(id));
        slots.reserve(id).unwrap();
    }
    assert_eq!(slots.choose(None, false), None);
    assert_eq!(slots.view(Some(63)), ([0; 4], 0));
    assert!(slots.reserve(255).is_err());
    assert!(slots.reserve(0).is_err());
    assert!(slots.reserve(256).is_err());
    assert_eq!(slots.collect(255), Ok(1));
    assert_eq!(slots.choose(None, true), None);
    assert_eq!(slots.view(Some(255)), ([0; 4], 0));
    assert_eq!(slots.choose(None, false), Some(255));
    assert_eq!(slots.collect(63), Ok(1));
    assert_eq!(slots.collect(63), Ok(0));
    assert!(slots.collect(63).is_err());
    assert_eq!(slots.choose(None, false), Some(63));
    assert_eq!(slots.choose(Some(63), false), Some(255));
    assert_eq!(slots.view(Some(63)), ([0, 0, 0, 1 << 63], 1));
    assert_eq!(slots.view(None), ([1 << 63, 0, 0, 1 << 63], 3));
}

#[test]
fn handoff_snapshot_tracks_live_sources_across_reuse() {
    let mask = [0b101, 1, 1 << 63, 1 << 63];
    let mut slots = Capacity::new(mask, 5, 2);
    assert_eq!(slots.sources(mask, 0).next(), None);
    for cpu in [0, 2, 2, 64, 191, 255] {
        slots.reserve(cpu).unwrap();
    }
    let snapshot = slots.sources(mask, 1);
    slots.collect(2).unwrap();
    slots.collect(191).unwrap();
    assert_eq!(snapshot.collect::<Vec<_>>(), [2, 64, 191, 255, 0]);
    assert_eq!(
        slots.sources(mask, 255).collect::<Vec<_>>(),
        [255, 0, 2, 64]
    );
    slots.collect(2).unwrap();
    assert_eq!(slots.sources(mask, 63).collect::<Vec<_>>(), [64, 255, 0]);
}

#[test]
fn compare_scan_for_every_width() {
    let mut random = 0xfab6_9292_b49b_28c1u64;
    let mut word = || {
        random ^= random << 7;
        random ^= random >> 9;
        random as usize
    };
    for count in 1..=MAX_CPUS {
        let mut ids = Vec::new();
        let mut mask = [0u64; 4];
        for i in 0..count {
            let id = (253 * i + 63) % MAX_CPUS;
            ids.push(id);
            mask[id / 64] |= 1 << (id % 64);
        }
        ids.sort();
        for depth in 1..=2 {
            let mut slots = Capacity::new(mask, count, depth);
            let mut scan = [0; MAX_CPUS];
            let mut next = 0;
            for _ in 0..1024 {
                let omit = (word() & 1 == 0).then(|| ids[word() % count]);
                let (m, n) = slots.view(omit);
                let mut expected = [0; 4];
                let mut total = 0;
                let idle = word() % 3 == 0;
                let mut best = None;
                for &i in &ids {
                    assert_eq!(scan[i], slots.used(i));
                    if Some(i) == omit || scan[i] == depth {
                        continue;
                    }
                    total += depth - scan[i];
                    expected[i / 64] |= 1 << (i % 64);
                    if !idle || scan[i] == 0 {
                        let rank = (scan[i], (i + MAX_CPUS - next) % MAX_CPUS, i);
                        best = Some(best.map_or(rank, |v| rank.min(v)));
                    }
                }
                assert_eq!((m, n), (expected, total));
                if word() & 31 == 0 {
                    let mut sources = ids
                        .iter()
                        .copied()
                        .filter(|&i| scan[i] > 0)
                        .collect::<Vec<_>>();
                    sources.sort_by_key(|&i| (i + MAX_CPUS - next) % MAX_CPUS);
                    assert_eq!(slots.sources(mask, next).collect::<Vec<_>>(), sources);
                }
                let picked = slots.choose(omit, idle);
                assert_eq!(picked, best.map(|b| b.2));
                if let Some(cpu) = picked {
                    next = (cpu + 1) % MAX_CPUS;
                    scan[cpu] += 1;
                    assert_eq!(slots.reserve(cpu), Ok(scan[cpu]));
                }
                let cpu = ids[word() % count];
                if scan[cpu] != 0 && word() % 4 != 0 {
                    scan[cpu] -= 1;
                    assert_eq!(slots.collect(cpu), Ok(scan[cpu]));
                }
            }
        }
    }
}
