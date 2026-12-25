#![forbid(unsafe_code)]

use glenda_core::{
    cspace::{AGAIN, BUSY, EXHAUSTED, REVOKED, STALE, Space},
    invoke::{BAD_HANDLE, DENIED, RANGE, Reply},
    ipc::{Channel, Receiver},
    untyped::{Memory, ROOT},
};

const W: u64 = 64;
const ALL: u64 = W | 2 | 8;

fn boundary<const N: usize>() {
    let mut s = Space::<N>::new(1);
    let stride = N.next_power_of_two() as u64;
    let mut handles = Vec::new();
    for i in 0..N as u64 {
        let h = if i == 0 { stride } else { i };
        s.install(h, h, 2, ALL, false).unwrap();
        handles.push(h);
    }
    if N as u64 != stride {
        assert!(s.install(N as u64, 1, 2, ALL, false).is_err());
    }
    for h in handles {
        assert_eq!(s.lookup(h).unwrap().oid, h);
        s.close(h).unwrap();
        assert_eq!(s.install(h, 1, 2, ALL, false), Err(STALE));
        s.install(h + stride, 1, 2, ALL, false).unwrap();
        assert_eq!(s.lookup(h), Err(BAD_HANDLE));
    }
}

#[test]
fn generation() {
    boundary::<1>();
    boundary::<7>();
    boundary::<255>();
    boundary::<256>();
    let mut s = Space::<2>::new(1);
    s.install(2, 1, 2, ALL, false).unwrap();
    s.install(u64::MAX, 2, 2, ALL, false).unwrap();
    s.close(u64::MAX).unwrap();
    assert_eq!(s.derive(2, W, 0), Err(EXHAUSTED));
    assert_eq!(s.lookup(1), Err(BAD_HANDLE));
}

#[test]
fn rights() {
    for parent in 1..256 {
        for child in 1..256 {
            let mut s = Space::<2>::new(1);
            s.install(1, 1, 2, parent, false).unwrap();
            let result = s.derive(1, child, 0);
            if parent & 2 == 0 || parent & child != child {
                assert_eq!(result, Err(DENIED));
            } else {
                assert_eq!(s.lookup(result.unwrap()).unwrap().rights, child);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Close,
    Restrict,
    Revoke,
    Ancestor,
}

fn history(change: Change, order: &[usize]) {
    let mut s = Space::<16>::new(1);
    s.install(1, 1, 2, ALL, false).unwrap();
    s.install(2, 1, 2, ALL, false).unwrap();
    let h = s.derive(1, ALL, 0).unwrap();
    let child = s.derive(h, W, 0).unwrap();
    if change == Change::Ancestor {
        s.close(h).unwrap();
    }
    let mut changed = false;
    let mut ticket = None;
    let mut leases = Vec::new();
    let mut derived = None;
    let revoke = matches!(change, Change::Revoke | Change::Ancestor);
    for &op in order {
        let parent_ok = !changed && change != Change::Ancestor;
        let descendant_ok = !(changed && revoke);
        match op {
            0 => {
                let _snapshot = s.lookup(h);
            }
            1 => {
                let d = s.derive(h, W, 0);
                assert_eq!(d.is_ok(), parent_ok, "{change:?} {order:?}");
                derived = d.ok();
            }
            2 | 3 => {
                let result = s.admit(if op == 2 { h } else { child }, W);
                assert_eq!(
                    result.is_ok(),
                    if op == 2 { parent_ok } else { descendant_ok },
                    "{change:?} {order:?}"
                );
                if let Ok(id) = result {
                    leases.push((op, id));
                }
            }
            4 => {
                ticket = match change {
                    Change::Close => {
                        s.close(h).unwrap();
                        None
                    }
                    Change::Restrict => Some(s.restrict(7, h, ALL - W).unwrap()),
                    Change::Revoke => Some(s.revoke(7, h).unwrap()),
                    Change::Ancestor => Some(s.revoke(7, 1).unwrap()),
                };
                changed = true;
            }
            5 => {
                if let Some(t) = ticket {
                    assert_eq!(s.finish(8, t), Err(STALE));
                    let blocked = leases.iter().any(|&(who, _)| revoke || who == 2);
                    assert_eq!(s.progress(7, t), if blocked { Err(AGAIN) } else { Ok(()) });
                }
            }
            _ => unreachable!(),
        }
        assert_eq!(s.lookup(2).unwrap().rights, ALL);
        for handle in Some(child).into_iter().chain(derived) {
            assert_eq!(s.lookup(handle).is_ok(), !(changed && revoke));
        }
    }
    for (_, id) in leases {
        s.complete(id).unwrap();
        assert_eq!(s.complete(id), Err(STALE));
    }
    if let Some(t) = ticket {
        s.finish(7, t).unwrap();
        assert_eq!(s.finish(7, t), Err(STALE));
    }
    if revoke {
        assert_eq!(s.lookup(child), Err(BAD_HANDLE));
    }
}

#[test]
fn admission_orders() {
    fn walk(prefix: &mut Vec<usize>) {
        if prefix.len() == 6 {
            for change in [
                Change::Close,
                Change::Restrict,
                Change::Revoke,
                Change::Ancestor,
            ] {
                history(change, prefix);
            }
        }
        for op in 0..6 {
            if !prefix.contains(&op) && (op != 1 || prefix.contains(&0)) {
                prefix.push(op);
                walk(prefix);
                prefix.pop();
            }
        }
    }
    walk(&mut Vec::new());
}

#[test]
fn deep_sources() {
    for depth in [7, 8, 9] {
        let mut s = Space::<12>::new(1);
        s.install(1, 1, 2, ALL, false).unwrap();
        let mut h = 1;
        for _ in 1..depth {
            h = s.derive(h, ALL, 0).unwrap();
        }
        let t = s.revoke(1, 1).unwrap();
        assert_eq!(s.admit(h, W), Err(REVOKED));
        s.finish(1, t).unwrap();
        assert_eq!(s.lookup(h), Err(BAD_HANDLE));
    }
}

#[test]
fn intervals() {
    const P: u64 = 4096;
    let ranges: Vec<_> = (0..4)
        .flat_map(|a| (a + 1..=4).map(move |b| (a, b)))
        .collect();
    for code in 0..10usize.pow(4) {
        let mut ram = [0xaa; 4 * 4096];
        let mut m = Memory::<6>::ram(&mut ram, 0x10000, P, false, 1).unwrap();
        let mut pages = [false; 4];
        let mut live = Vec::new();
        for step in 0..4 {
            let (a, b) = ranges[code / 10usize.pow(step) % 10];
            let start = a as u64 * P;
            let size = (b - a) as u64 * P;
            let shape = [2, 511, size, 0, 0, 0, 0, 0];
            let result = m.retype(ROOT, start, size, shape);
            if pages[a..b].contains(&true) {
                assert_eq!(result, Err(BUSY), "code={code}");
            } else {
                let (h, _) = result.unwrap();
                pages[a..b].fill(true);
                live.push((start, size, h, shape));
                m.write_bytes(h, 0, &[1]).unwrap();
            }
            assert_eq!(
                m.usage(ROOT),
                Ok((
                    live.len() as u64,
                    pages.iter().filter(|&&v| v).count() as u64 * P
                ))
            );
        }
        while !live.is_empty() {
            let (start, size, h, shape) = live.remove(live.len() / 2);
            assert_eq!(m.reclaim(1, ROOT, start, size), Err(BUSY));
            m.close(h).unwrap();
            assert_eq!(m.reclaim(1, ROOT, start, size + P), Err(RANGE));
            let t = m.reclaim(1, ROOT, start, size).unwrap();
            assert_eq!(m.progress(2, t), Err(STALE));
            for left in (1..=size / P).rev() {
                assert_eq!(m.finish(1, t), Err(AGAIN));
                assert_eq!(m.retype(ROOT, start, size, shape), Err(BUSY));
                assert_eq!(
                    m.progress(1, t),
                    if left == 1 { Ok(()) } else { Err(AGAIN) }
                );
            }
            let (new, _) = m.retype(ROOT, start, size, shape).unwrap();
            assert_ne!(h, new);
            m.finish(1, t).unwrap();
            assert_eq!(m.finish(1, t), Err(STALE));
            assert_eq!(m.retype(ROOT, start, size, shape), Err(BUSY));
        }
        assert!(ram.iter().all(|&v| v != 1));
    }
}

fn word(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

fn ipc_trace(ops: &[usize]) {
    let mut sender = Space::<8>::new(1);
    sender.install(1, 1, 6, 1024, false).unwrap();
    let mut receiver = Space::<2>::new(1);
    receiver.install(1, 1, 6, 2048, false).unwrap();
    let r = Receiver {
        space: &receiver,
        h: 1,
        principal: 2,
        instance: 1,
    };
    let mut serial = 0;
    let mut c = Channel::<8, 8>::new(&mut sender, 1, 1, 1, &mut serial, 2, 2).unwrap();
    let mut queue = Vec::new();
    let mut delivered = Vec::new();
    let mut published = Vec::new();
    let mut ack = 0;
    let mut sent = 0;
    let mut old_ids = Vec::new();
    for &op in ops {
        let key = if op % 2 == 0 { 1u64 } else { u64::MAX };
        match op {
            0 | 1 => {
                let mut record = [0; 128];
                record[0] = 1;
                record[8..16].copy_from_slice(&key.to_le_bytes());
                record[40] = key as u8;
                let result = c.submit(1, sent, 1, 0, |_| record);
                if queue.contains(&key)
                    || delivered.iter().any(|&(k, _)| k == key)
                    || published[ack..].iter().any(|&(k, _)| k == key)
                {
                    assert_eq!(result, Reply(BUSY, 0, sent), "{ops:?}");
                } else {
                    queue.push(key);
                    sent += 1;
                    assert_eq!(result, Reply(0, 1, sent));
                }
            }
            2 | 3 => {
                let result = c.cancel(1, key);
                if let Some(i) = queue.iter().position(|&k| k == key) {
                    published.push((queue.remove(i), -13));
                    result.unwrap();
                } else if delivered.iter().any(|&(k, _)| k == key) {
                    result.unwrap();
                } else {
                    assert_eq!(result, Err(STALE));
                }
            }
            4 => {
                let mut rx = [0; 1024];
                let result = c.take(r, 1, 0, &mut rx);
                if queue.is_empty() {
                    assert_eq!(result, Err(AGAIN));
                } else {
                    let k = queue.remove(0);
                    assert_eq!(result, Ok(Reply(0, 1, (!queue.is_empty()) as u64)));
                    assert_eq!(rx[64], k as u8, "{ops:?}");
                    let id = word(&rx, 32);
                    assert!(id != 0 && !old_ids.contains(&id));
                    old_ids.push(id);
                    delivered.push((k, id));
                }
            }
            5 | 6 => {
                if let Some(i) = delivered.iter().position(|&(k, _)| k == key) {
                    let (_, id) = delivered.remove(i);
                    c.reply(r, id, 0, 0, 0, None).unwrap();
                    published.push((key, 0));
                    assert_eq!(c.reply(r, id, 0, 0, 0, None), Err(STALE));
                } else {
                    assert_eq!(c.reply(r, 0, 0, 0, 0, None), Err(STALE));
                }
            }
            7 => {
                if ack < published.len() {
                    ack += 1;
                }
                c.ack(1, ack as u64).unwrap();
            }
            _ => unreachable!(),
        }
        let tail = published.len() as u64;
        assert_eq!(c.cursors(), (sent, ack as u64, tail, tail + 1), "{ops:?}");
        assert_eq!(
            sent as usize,
            queue.len() + delivered.len() + published.len()
        );
        assert!(c.completion(tail).is_none());
        if ack > 0 {
            assert!(c.completion(ack as u64 - 1).is_none());
        }
        for (i, &(cookie, status)) in published.iter().enumerate().skip(ack) {
            let rec = c.completion(i as u64).unwrap();
            assert_eq!(
                (word(rec, 0), word(rec, 8) as i64, word(rec, 32)),
                (cookie, status, i as u64 + 1),
                "{ops:?}"
            );
        }
    }
}

#[test]
fn ipc_orders() {
    for code in 0..8usize.pow(6) {
        ipc_trace(&std::array::from_fn::<_, 6, _>(|i| (code >> (3 * i)) & 7));
    }
    ipc_trace(&[0, 1, 4, 4, 5, 6, 7, 7].repeat(10));
}

#[test]
fn full_ring() {
    let mut sender = Space::<8>::new(1);
    sender.install(1, 1, 6, 1024, false).unwrap();
    let mut serial = 0;
    let mut c = Channel::<8, 8>::new(&mut sender, 1, 1, 1, &mut serial, 8, 2).unwrap();
    let record = |cookie| {
        let mut data = [0; 128];
        data[0] = 1;
        data[8] = cookie;
        data
    };
    assert_eq!(
        c.submit(1, 0, 8, 0, |i| record(i as u8 + 1)),
        Reply(0, 8, 8)
    );
    for key in (1..=8).rev() {
        c.cancel(1, key).unwrap();
        assert_eq!(word(c.completion(8 - key).unwrap(), 0), key);
        assert_eq!(c.submit(1, 8, 1, 0, |_| record(9)), Reply(AGAIN, 0, 8));
    }
    c.ack(1, 1).unwrap();
    assert_eq!(c.submit(1, 8, 1, 0, |_| record(8)), Reply(0, 1, 9));
    c.cancel(1, 8).unwrap();
    for i in 1..8 {
        assert_eq!(word(c.completion(i).unwrap(), 0), 8 - i);
    }
    assert_eq!(word(c.completion(8).unwrap(), 0), 8);
}
