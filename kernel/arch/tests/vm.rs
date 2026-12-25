//! Host tests for leaf-table coverage and the page service exchange.
#![cfg(not(target_os = "none"))]

#[path = "../src/pages.rs"]
mod pages;
#[path = "../src/vm/regions.rs"]
mod regions;

mod paging {
    pub const PAGE: u64 = 4096;
    pub const BIG: u64 = 2 << 20;
}

mod platform {
    pub fn fail(reason: &str) -> ! {
        panic!("{reason}")
    }
}

#[test]
fn leaf_tables_match_per_page_walk() {
    use paging::BIG;
    const PAGE: u64 = 4096;
    for start in [0x10000, BIG - PAGE, BIG, BIG + PAGE, (1 << 38) - 4 * BIG] {
        for pages in [0, 1, 2, 511, 512, 513, 1024, 1025] {
            let end = start + pages * PAGE;
            let mut expected: Vec<_> = (start..end).step_by(PAGE as usize).collect();
            expected.dedup_by_key(|addr| *addr / BIG);
            assert_eq!(
                regions::leaf_starts(start, end).collect::<Vec<_>>(),
                expected
            );
        }
    }
}

// Simulate an ordered service. Words 100 and 101 track issued and returned
// keys independently, beyond the largest batch payload.
#[unsafe(no_mangle)]
unsafe extern "C" fn glenda_leaf_call(_: u64, _: u64, op: u64, bank: u64) -> u64 {
    // SAFETY: Each test owns its bank for the duration of the synchronous call.
    let p = unsafe { &mut *(bank as *mut [u64; 512]) };
    let n = p[5];
    match op {
        1 => p[8] = n,
        2 => {
            p[8] -= n;
            for i in 0..n as usize {
                p[100] += 1;
                p[9 + i] = p[100];
            }
        }
        3 => {
            for i in 0..n as usize {
                p[101] += 1;
                if p[9 + i] != p[101] {
                    return 1;
                }
            }
            p[8] += n;
        }
        4 => return p[8],
        _ => return 1,
    }
    0
}

#[test]
fn full_and_short_batches_preserve_order_and_drain_unused_keys() {
    for (count, taken) in [(1, 1), (63, 1), (64, 64), (65, 65), (131, 129), (131, 131)] {
        let mut bank = [0u64; 512];
        let mut pages = pages::Pages::new(1, bank.as_mut_ptr() as u64, 0);
        pages.start(0, count, 1).unwrap();
        for i in 0..taken {
            assert_eq!(pages.take(count - i), (i + 1) as u64);
        }
        for key in 1..=taken as u64 {
            pages.give(key);
        }
        pages.finish(count).unwrap();
        assert_eq!(bank[101], count as u64);
    }
}

#[path = "../src/vm/publication.rs"]
mod publication;

mod machine {
    use std::cell::RefCell;
    thread_local! {
        pub static EVENTS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    }
    pub fn publish_code(alias: u64, bytes: u64) {
        assert_eq!(bytes, 4096);
        EVENTS.with_borrow_mut(|events| events.push(alias));
    }
}

#[test]
fn publish_disjoint_aliases_before_return_including_errors() {
    fn walk(pages: &[u64], fail_at: Option<usize>) -> Result<(), i64> {
        let mut batch = publication::Publication::default();
        for (i, &p) in pages.iter().enumerate() {
            if Some(i) == fail_at {
                return Err(-12);
            }
            batch.stage(p);
        }
        Ok(())
    }
    let pages = [0x3000, 0x1000, 0xa000, 0x3000];
    for n in 0..=pages.len() {
        let fail = (n < pages.len()).then_some(n);
        assert_eq!(
            walk(&pages, fail),
            if fail.is_some() { Err(-12) } else { Ok(()) }
        );
        assert_eq!(machine::EVENTS.take(), &pages[..n.min(1)]);
    }
    walk(&[], None).unwrap();
    assert!(machine::EVENTS.take().is_empty());
}
