//! W3 retains the original selection and writes the three output sets only
//! after a complete successful scan. It shares the W2 per-thread poll rows.
use super::{Args, Bank, POLL, Pending, Result, THREADS, copy_user, now};

#[derive(Clone, Copy)]
pub(super) struct Selection {
    sets: [u64; 3],
    bytes: usize,
    rows: usize,
    timeout: u64,
    until: u64,
    nanos: bool,
    pub(super) masked: bool,
}

impl Selection {
    pub(super) fn remaining(self, bank: &Bank) {
        if self.timeout == 0 {
            return;
        }
        let ns = self.until.saturating_sub(now());
        let scale = if self.nanos { 1 } else { 1000 };
        let mut value = [0; 16];
        value[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
        value[8..].copy_from_slice(&(ns % 1_000_000_000 / scale).to_le_bytes());
        // A read-only timeout must not override the completed I/O result.
        let _ = bank.write(self.timeout, &value);
    }

    pub(super) fn scan(self, bank: &Bank) -> Result<i64> {
        let mut poll = POLL.lock();
        let page = &mut poll[bank.field(34) as usize];
        bank.scan_rows(page, self.rows, self.until)?;
        let rows = &page.rows[..self.rows];
        let mut sets = [[0u8; 128]; 3];
        let mut result = 0;
        for row in rows {
            let fd = *row as u32 as usize;
            let mask = (*row >> 32) & 0xffff;
            let ready = *row >> 48;
            if ready & 32 != 0 {
                return Err(-9);
            }
            for (i, (ask, report)) in [(1, 25), (4, 12), (2, 2)].into_iter().enumerate() {
                if mask & ask != 0 && ready & report != 0 {
                    sets[i][fd / 8] |= 1 << (fd % 8);
                    result += 1;
                }
            }
        }
        drop(poll);
        if self.bytes != 0 {
            for (i, addr) in self.sets.into_iter().enumerate() {
                if addr != 0 {
                    bank.write(addr, &sets[i][..self.bytes])?;
                }
            }
        }
        Ok(result)
    }
}

impl Bank {
    pub(super) fn begin_select(&self, r: &Args) -> Result<i64> {
        let nfds = r.int(0) as usize;
        let form = r.int(44);
        let pair = r.word(36);
        if nfds > 1024 || form > 1 || (form == 0 && pair != 0) {
            return Err(-22);
        }
        let mask = if pair != 0 {
            let pair = self.read::<16>(pair)?;
            let ptr = u64::from_le_bytes(pair[..8].try_into().unwrap());
            if ptr == 0 {
                None
            } else {
                if u64::from_le_bytes(pair[8..].try_into().unwrap()) != 8 {
                    return Err(-22);
                }
                Some(u64::from_le_bytes(self.read(ptr)?))
            }
        } else {
            None
        };
        let mut selection = Selection {
            sets: [r.word(4), r.word(12), r.word(20)],
            bytes: nfds.div_ceil(64) * 8,
            rows: 0,
            timeout: r.word(28),
            until: u64::MAX,
            nanos: form == 1,
            masked: mask.is_some(),
        };
        if selection.timeout != 0 {
            let ts = self.read::<16>(selection.timeout)?;
            let sec = i64::from_le_bytes(ts[..8].try_into().unwrap());
            let sub = u64::from_le_bytes(ts[8..].try_into().unwrap());
            let scale = if selection.nanos { 1 } else { 1000 };
            if sec < 0 || sub >= 1_000_000_000 / scale {
                return Err(-22);
            }
            selection.until = now()
                .saturating_add((sec as u64).saturating_mul(1_000_000_000))
                .saturating_add(sub * scale);
        }
        let mut input = [[0u8; 128]; 3];
        let tid = self.field(34) as usize;
        for (i, addr) in selection.sets.into_iter().enumerate() {
            if addr != 0
                && nfds != 0
                && !copy_user(
                    self.field(21),
                    false,
                    addr,
                    input[i].as_mut_ptr() as u64,
                    selection.bytes as u64,
                )
            {
                return Err(-14);
            }
        }
        {
            let mut poll = POLL.lock();
            poll[tid].keys.fill(0);
            for fd in 0..nfds {
                let mut ask = 0u64;
                for (i, flag) in [1, 4, 2].into_iter().enumerate() {
                    if input[i][fd / 8] & (1 << (fd % 8)) != 0 {
                        ask |= flag;
                    }
                }
                if ask == 0 {
                    continue;
                }
                if fd >= poll[tid].rows.len() {
                    return Err(-9);
                }
                poll[tid].rows[selection.rows] = fd as u64 | (ask << 32);
                selection.rows += 1;
            }
        }
        // The process service and the registration table share the native
        // scheduler's serialized turn. Publish before the first level scan,
        // with no signal delivery between mask exchange and publication.
        {
            let mut states = THREADS.lock();
            if let Some(mask) = mask {
                self.process(86, [mask, 0, 0, 0])?;
            }
            states.rows[tid].wait = Pending::Select(selection);
        }
        let rc = selection.scan(self);
        if rc != Err(-11) {
            THREADS.lock().rows[tid].wait = Pending::Idle;
            if selection.masked {
                self.process(92, [0; 4])?;
            }
            if rc.is_ok() {
                selection.remaining(self);
            }
        }
        rc
    }
}
