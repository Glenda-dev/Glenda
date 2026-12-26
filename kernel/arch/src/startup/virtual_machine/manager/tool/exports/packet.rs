//! Negotiated 4096-byte typed ports. The values prefix is separate from
//! exactly one optional input snapshot and one checked destination.
use super::*;
fn u32at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn u64at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn loan(b: &[u8], pos: usize, n: usize) -> Core<usize> {
    let off = u64at(b, pos + 8) as usize;
    if u64at(b, pos) != 1 || n == 0 || n > 4096 || off > 4096 - n {
        return Err(-3);
    }
    Ok(off)
}
pub(super) struct Expected {
    prefix: [u8; 40],
    op: [u8; 16],
    offset: usize,
    limit: usize,
}
impl Expected {
    pub(super) fn build(
        id: u64,
        session: u64,
        seq: u64,
        proto: u64,
        op: u32,
        body: &[u8],
        heap: &[u8],
        b: &mut [u8; 4224],
    ) -> Core<(Self, usize)> {
        let mut expected = Self {
            prefix: [0; 40],
            op: [0; 16],
            offset: 0,
            limit: 0,
        };
        b[..128].fill(0);
        let mut input = 0;
        let mut src = 0;
        let values = match (proto, op) {
            (5, 1) if body.len() == 36 => {
                expected.op.copy_from_slice(&body[..16]);
                b[36] = 1;
                input = u32at(body, 16) as usize;
                src = loan(body, 20, input)?;
                b[64..84].copy_from_slice(&body[..20]);
                20
            }
            (6, 1) if body.len() == 28 => {
                expected.limit = u32at(body, 8) as usize;
                expected.offset = loan(body, 12, expected.limit)?;
                b[64..76].copy_from_slice(&body[..12]);
                12
            }
            (7, 1) if body.len() == 52 => {
                input = u32at(body, 12) as usize;
                src = loan(body, 16, input)?;
                expected.limit = u32at(body, 32) as usize;
                expected.offset = loan(body, 36, expected.limit)?;
                if u64at(body, 0) != 1
                    || u32at(body, 8) != 1
                    || &heap[src..src + input] != b"\x01\0\0\0\x07\0\0\0version"
                {
                    return Err(2);
                }
                b[64..80].copy_from_slice(&body[..16]);
                b[80..84].copy_from_slice(&body[32..36]);
                20
            }
            (6 | 7, 2) if body.is_empty() => 0,
            _ => return Err(-3),
        };
        b[..8].copy_from_slice(b"KHR1\x01\0\x01\0");
        for (part, v) in
            b[8..32]
                .chunks_exact_mut(8)
                .zip([channels::GENERATIONS[id as usize - 4], seq, session])
        {
            part.copy_from_slice(&v.to_le_bytes())
        }
        b[32..36].copy_from_slice(&op.to_le_bytes());
        for (part, v) in b[40..52]
            .chunks_exact_mut(4)
            .zip([values, input, expected.limit])
        {
            part.copy_from_slice(&(v as u32).to_le_bytes())
        }
        b[64 + values..64 + values + input].copy_from_slice(&heap[src..src + input]);
        expected.prefix.copy_from_slice(&b[..40]);
        expected.prefix[6] = 2;
        Ok((expected, 64 + values + input))
    }
    pub(super) fn parse(&self, proto: u64, op: u32, b: &[u8]) -> Core<(Answer, u64, usize, usize)> {
        if b.len() < 64 || b[..40] != self.prefix || u32at(b, 44) != 0 {
            return Err(-60);
        }
        let values = u32at(b, 40) as usize;
        let out = u32at(b, 48) as usize;
        let status = u32at(b, 52);
        let token = u64at(b, 56);
        if values > 64 || out > self.limit || b.len() != 64 + values + out {
            return Err(-61);
        }
        if status != 0 {
            if values + out != 0
                || token != 0
                || !(1..=if proto == 7 { 10 } else { 3 }).contains(&status)
            {
                return Err(-62);
            }
            return Ok((Answer::error(status as i64), 0, 0, 0));
        }
        if proto != 5 && token != 0 {
            return Err(-63);
        }
        let a = match (proto, op) {
            (5, 1) if values == 16 && token > 1 && b[64..80] == self.op => {
                Answer::words(&[u64at(b, 64), u64at(b, 72)])?
            }
            (6, 1) if values == 4 && u32at(b, 64) as usize == out => Answer::value(out as u64),
            (7, 1) if values == 16 && u32at(b, 72) as usize == out && u32at(b, 76) <= 1 => {
                Answer::words(&[u64at(b, 64), u64at(b, 72)])?
            }
            (6 | 7, 2) if values == 0 => Answer::value(0),
            _ => return Err(-64),
        };
        Ok((a, token, self.offset, out))
    }
}
pub(super) fn stream(b: &[u8]) -> Core<(usize, usize)> {
    if b.len() != 20 {
        return Err(-3);
    }
    let n = u32at(b, 0) as usize;
    Ok((loan(b, 4, n)?, n))
}
