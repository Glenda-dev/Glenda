//! Host-only benchmarks. Run with tests/bench/core.sh.
#![feature(test)]
#![forbid(unsafe_code)]

extern crate test;

use glenda_core::{
    clock::ClockScale,
    cspace::{REVOKED, Space},
    invoke::{BAD_HANDLE, Reply},
    ipc::{Channel, Receiver},
};
use std::hint::black_box;
use test::Bencher;

const BATCH: usize = 1024;

fn full_width(hz: u64, ticks: u64) -> u64 {
    (u128::from(ticks) * 1_000_000_000 / u128::from(hz)).min(u128::from(u64::MAX)) as u64
}

fn clock<const REFERENCE: bool>(b: &mut Bencher, hz: u64) {
    let hz = black_box(hz);
    let scale = ClockScale::new(hz).unwrap();
    let ticks: [u64; BATCH] = std::array::from_fn(|i| i as u64 * 1_000_003 + 17);
    let last = (u128::from(u64::MAX) * u128::from(hz) / 1_000_000_000) as u64;
    for t in ticks
        .into_iter()
        .chain([0, 1, hz - 1, hz, last, last + 1, u64::MAX])
    {
        assert_eq!(scale.nanos(t), full_width(hz, t));
    }
    b.iter(|| {
        let mut total = 0u64;
        for &t in black_box(&ticks) {
            let ns = if REFERENCE {
                full_width(hz, t)
            } else {
                scale.nanos(t)
            };
            total = total.wrapping_add(black_box(ns));
        }
        total
    });
}

#[bench]
fn nanos_10mhz(b: &mut Bencher) {
    clock::<false>(b, 10_000_000)
}
#[bench]
fn divide_10mhz(b: &mut Bencher) {
    clock::<true>(b, 10_000_000)
}
#[bench]
fn nanos_24mhz(b: &mut Bencher) {
    clock::<false>(b, 24_000_000)
}
#[bench]
fn divide_24mhz(b: &mut Bencher) {
    clock::<true>(b, 24_000_000)
}

fn lookup<const N: usize>(b: &mut Bencher, depth: usize, stale: bool, revoked: bool) {
    let mut space = Space::<N>::new(1);
    let mut pool: Vec<_> = (1..=(N / 2 / (depth + 1)) as u64).collect();
    for &h in &pool {
        space.install(h, 400 + h, 6, 15, false).unwrap();
    }
    for h in &mut pool {
        let root = *h;
        for _ in 0..depth {
            *h = space.derive(*h, 15, 0).unwrap();
        }
        if revoked {
            space.revoke(1, root).unwrap();
        }
    }
    let mut seed = 123456789u64;
    let keys: [u64; BATCH] = std::array::from_fn(|i| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let pos = seed as usize % pool.len();
        let key = pool[pos];
        let invalid = stale && i % 2 == 0;
        let key = if invalid { key + N as u64 * 100 } else { key };
        let expected = if invalid {
            Err(BAD_HANDLE)
        } else if revoked {
            Err(REVOKED)
        } else {
            Ok(401 + pos as u64)
        };
        assert_eq!(space.lookup(key).map(|v| v.oid), expected);
        key
    });
    b.iter(|| {
        let mut total = 0u64;
        for &key in black_box(&keys) {
            total = total.wrapping_add(match space.lookup(key) {
                Ok(v) => v.oid ^ v.rights ^ v.branch ^ v.tag ^ u64::from(v.ty),
                Err(e) => e as u64,
            });
        }
        total
    });
}

#[bench]
fn root_16(b: &mut Bencher) {
    lookup::<16>(b, 0, false, false)
}
#[bench]
fn root_256(b: &mut Bencher) {
    lookup::<256>(b, 0, false, false)
}
#[bench]
fn derived_16(b: &mut Bencher) {
    lookup::<16>(b, 1, false, false)
}
#[bench]
fn derived_256(b: &mut Bencher) {
    lookup::<256>(b, 4, false, false)
}
#[bench]
fn stale_half_16(b: &mut Bencher) {
    lookup::<16>(b, 0, true, false)
}
#[bench]
fn stale_half_256(b: &mut Bencher) {
    lookup::<256>(b, 0, true, false)
}
#[bench]
fn revoked_256(b: &mut Bencher) {
    lookup::<256>(b, 4, false, true)
}

#[bench]
fn ipc_round_trip(b: &mut Bencher) {
    let mut sender = Space::<16>::new(42);
    sender.install(1, 7, 6, 1 << 10, false).unwrap();
    let mut receiver = Space::<4>::new(42);
    receiver.install(1, 7, 6, 1 << 11, false).unwrap();
    let r = Receiver {
        space: &receiver,
        h: 1,
        principal: 6,
        instance: 2,
    };
    let mut ids = 0;
    let mut q = Channel::<16, 16>::new(&mut sender, 5, 7, 1, &mut ids, 16, 8).unwrap();
    let mut out = [0; 1024];
    let mut record = [0; 128];
    record[0] = 1;
    let mut seq = 0u64;
    b.iter(|| {
        for _ in 0..64 {
            let next = seq + 1;
            record[8..16].copy_from_slice(&next.to_le_bytes());
            assert_eq!(
                q.submit(1, seq, 1, 0, |_| black_box(record)),
                Reply(0, 1, next)
            );
            assert_eq!(q.take(r, 1, 0, &mut out), Ok(Reply(0, 1, 0)));
            let id = u64::from_le_bytes(black_box(&out)[32..40].try_into().unwrap());
            q.reply(r, id, id, 0, 0, None).unwrap();
            assert_eq!(&q.completion(seq).unwrap()[..8], &next.to_le_bytes());
            assert_eq!(q.ack(1, next), Ok(Reply(0, next, next)));
            seq = next;
        }
        seq
    });
}
