use super::*;
use glenda_core::carrier::user_module::tool::{Client, Port, Route, Service};

struct Handle {
    client: Option<Client>,
    tag: u64,
    protocol: u64,
}
struct Record {
    op: u32,
    n: usize,
    input: [u8; 64],
    answer: Answer,
}
pub(super) struct Binding<'a> {
    pub(super) m: &'a mut Manager,
    owner: u64,
    epoch: u64,
    handles: [Option<Handle>; 8],
    receipts: [Option<Record>; 8],
    next: usize,
    pending: Option<(u64, u64)>,
    heap: &'a mut [u8],
    pub(super) count: u64,
    pub(super) grants: u64,
    pub(super) replay: u64,
    pub(super) denied: u64,
    pub(super) bytes: usize,
}
const FIRST: u64 = 0x100;
fn word(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap())
}
impl<'a> Binding<'a> {
    pub(super) fn new(m: &'a mut Manager, owner: u64, epoch: u64, heap: &'a mut [u8]) -> Self {
        Self {
            m,
            owner,
            epoch,
            handles: [const { None }; 8],
            receipts: [const { None }; 8],
            next: 0,
            pending: None,
            heap,
            count: 0,
            grants: 0,
            replay: 0,
            denied: 0,
            bytes: 0,
        }
    }
    fn command(&mut self, op: u64, tag: u64, a: u64, b: u64, c: u64) -> Core<(u64, u64)> {
        let mut w = [0; 32];
        w[..10].copy_from_slice(&[op, SUBJECT, SUPERVISOR, 7, 3, self.owner, tag, a, b, c]);
        let (code, v) = self.m.exchange(w).map_err(|_| -50)?;
        Ok((code, v[0]))
    }
    fn install(&mut self, p: &mut Proxy, protocol: u64, tag: u64, confirm: bool) -> Core<u64> {
        let route = if protocol == 8 {
            Route::Directory
        } else if protocol >= 3 {
            Route::Access
        } else {
            Route::Manager
        };
        if self.next >= self.handles.len() {
            return Err(-9);
        }
        let client = p.install(self.port(route)?, tag, route)?;
        p.verify(&client, self.port(route)?)?;
        if confirm && self.command(17, tag, 0, 0, 0)?.0 != 0 {
            p.revoke(client)?;
            return Err(-51);
        }
        // Revalidate the issuing authority after confirmation, without yielding
        // between the final branch check and local publication.
        if protocol != 8 && self.command(15, tag, protocol, 1, 0)?.0 != 0 {
            p.revoke(client)?;
            return Err(-52);
        }
        p.verify(&client, self.port(route)?)?;
        let logical = FIRST + self.next as u64;
        self.handles[self.next] = Some(Handle {
            client: Some(client),
            tag,
            protocol,
        });
        self.next += 1;
        Ok(logical)
    }
    pub(super) fn directory(&mut self, p: &mut Proxy) -> Core<u64> {
        let id = self.epoch;
        if self.m.provider.reader(self.owner, id, 4, 0, 0)?.0 != 0 {
            return Err(-58);
        }
        self.install(p, 8, id, false)
    }
    pub(super) fn initial(&mut self, p: &mut Proxy, scope: u64) -> Core<u64> {
        let (rc, tag) = self.command(14, 0, scope, self.owner + scope, 1)?;
        if rc != 0 {
            return Err(-53);
        }
        self.install(p, if scope == 6 { 3 } else { 1 }, tag, false)
    }
    fn idx(&self, h: u64) -> Option<usize> {
        h.checked_sub(FIRST)
            .filter(|&i| i < self.next as u64)
            .map(|i| i as usize)
    }
    pub(super) fn drained(&self) -> bool {
        self.pending.is_none() && self.handles.iter().flatten().all(|h| h.client.is_none())
    }
    pub(super) fn dispatch(
        &mut self,
        p: &mut Proxy,
        owner: u64,
        op: u32,
        buf: &[u8],
    ) -> Core<Answer> {
        self.count += 1;
        if owner != self.owner || buf.len() < 8 {
            return Err(-5);
        }
        let Some(i) = self.idx(word(buf, 0)) else {
            return Ok(Answer::error(-2));
        };
        let h = self.handles[i].as_ref().unwrap();
        let protocol = h.protocol;
        let Some(_) = h.client.as_ref() else {
            return Ok(Answer::error(7));
        };
        let size = match (protocol, op) {
            (1, 1) => 16,
            (8, 1 | 3) => 8,
            (8, 2) => 24,
            (1, 2) => 56,
            (1, 3 | 4) => 40,
            (1, 5) | (2, 1 | 7) | (3, 3) | (4, 4) => 8,
            (2, 2) | (3, 2) => 32,
            (3, 1) => 24,
            (4, 1) => 28,
            _ => return Ok(Answer::error(-1)),
        };
        if size != buf.len() {
            return Ok(Answer::error(-3));
        }
        let grant = matches!((protocol, op), (1, 2..=4) | (3, 1 | 2));
        let mut slot = None;
        if grant || (protocol, op) == (2, 2) {
            if word(buf, 1) != self.epoch || word(buf, 2) == 0 {
                return Ok(Answer::error(-3));
            }
            for r in self.receipts.iter().flatten() {
                if word(&r.input, 2) == word(buf, 2) {
                    if r.op != op || r.n != buf.len() || &r.input[..r.n] != buf {
                        return Ok(Answer::error(8));
                    }
                    self.replay += 1;
                    let a = r.answer;
                    if grant && a.business == 0 {
                        let item = self.handles[self.idx(a.value).ok_or(-6)?].as_ref().unwrap();
                        let Some(child) = item.client.as_ref() else {
                            return Ok(Answer::error(7));
                        };
                        let tag = item.tag;
                        let proto = item.protocol;
                        p.verify(
                            child,
                            match &mut self.m.owner {
                                Owner::User(m, _) => Port::user(m, proto >= 3)?,
                                Owner::Kernel(h, e) => Port::kernel(h, e, proto >= 3)?,
                            },
                        )?;
                        if self.command(15, tag, proto, 1, 0)?.0 != 0 {
                            return Ok(Answer::error(7));
                        }
                    }
                    return Ok(a);
                }
            }
            // New operations advance the issuer's single sequence. Only
            // an exact receipt above can reuse a serial from this epoch.
            if self
                .receipts
                .iter()
                .flatten()
                .any(|r| word(&r.input, 2) > word(buf, 2))
            {
                return Ok(Answer::error(4));
            }
            let Some(j) = self.receipts.iter().position(Option::is_none) else {
                return Ok(Answer::error(6));
            };
            let mut input = [0; 64];
            input[..buf.len()].copy_from_slice(buf);
            self.receipts[j] = Some(Record {
                op,
                n: buf.len(),
                input,
                answer: Answer::error(-5),
            });
            slot = Some(j)
        }
        let mut input = [0; 56];
        input[..buf.len() - 8].copy_from_slice(&buf[8..]);
        if (protocol, op) == (1, 2) {
            let view = self
                .idx(word(buf, 5))
                .and_then(|j| self.handles[j].as_ref());
            let Some(v) = view.filter(|v| v.protocol == 8 && v.client.is_some()) else {
                let a = Answer::error(-2);
                self.receipts[slot.ok_or(-6)?].as_mut().ok_or(-6)?.answer = a;
                return Ok(a);
            };
            p.verify(v.client.as_ref().ok_or(-6)?, self.m.provider.directory()?)?;
            input[32..40].copy_from_slice(&v.tag.to_le_bytes());
        }
        if (protocol, op) == (4, 1) {
            if word(&buf[12..], 0) != 1 {
                return Ok(Answer::error(-2));
            }
            // Replace the app's logical heap selector with this call's sole
            // protected destination binding. No user pointer enters the service.
            input[4..12].fill(0);
        }
        let c = self.handles[i].as_mut().unwrap().client.take().ok_or(-6)?;
        let mut a = p.transact(&c, self, owner, op, &input[..buf.len() - 8])?;
        if matches!((protocol, op), (8, 3) | (1, 5) | (2, 7) | (3, 3) | (4, 4)) && a.business == 0 {
            p.revoke(c)?
        } else {
            self.handles[i].as_mut().unwrap().client = Some(c)
        }
        if grant && a.business == 0 {
            if a.len != 16 || a.value != 0 || a.body[..16] != buf[8..24] {
                return Err(-54);
            }
            let (proto, tag) = self.pending.take().ok_or(-55)?;
            let logical = self.install(p, proto, tag, true)?;
            self.grants += 1;
            a = Answer::value(logical);
        }
        if let Some(j) = slot {
            self.receipts[j].as_mut().unwrap().answer = a
        }
        Ok(a)
    }
}
impl Service for Binding<'_> {
    fn port(&mut self, route: Route) -> Core<Port<'_>> {
        if route == Route::Directory {
            return self.m.provider.directory();
        }
        let terminal = route == Route::Access;
        match &mut self.m.owner {
            Owner::User(m, _) => Port::user(m, terminal),
            Owner::Kernel(h, e) => Port::kernel(h, e, terminal),
        }
    }
    fn process(&mut self, owner: u64, tag: u64, op: u32, b: &[u8]) -> Core<Answer> {
        if owner != self.owner {
            return Err(-5);
        }
        let proto = self
            .handles
            .iter()
            .flatten()
            .find(|h| h.tag == tag)
            .ok_or(-6)?
            .protocol;
        if proto == 8 {
            let (a, b) = if op == 2 {
                (word(b, 0), word(b, 1))
            } else {
                (0, 0)
            };
            let (rc, info) = self.m.provider.reader(owner, tag, u64::from(op), a, b)?;
            if rc != 0 {
                return Ok(Answer::error(rc as i64));
            }
            return Answer::words(
                &info[..match op {
                    1 => 4,
                    2 => 8,
                    _ => 0,
                }],
            );
        }
        let rc = self.command(15, tag, proto, op as u64, 0)?.0;
        if rc != 0 {
            self.denied += u64::from(rc == 2);
            return Ok(Answer::error(rc as i64));
        }
        let w = self.m.words;
        match (proto, op) {
            (1, 1) if word(b, 0) == 7 => Answer::words(&[
                w[3],
                w[26],
                w[10] | w[9] << 32,
                w[11] | w[12] << 32,
                w[13],
                self.m.layout.description.required,
            ]),
            (1, 2..=4) | (3, 1) => {
                if proto == 1 && op == 2 {
                    let (rc, view) = self.m.provider.reader(owner, word(b, 4), 1, 0, 0)?;
                    if rc != 0 {
                        return Ok(Answer::error(rc as i64));
                    }
                    if view[0] != w[27]
                        || view[2] != 1
                        || word(b, 2) != w[3]
                        || word(b, 3) != w[26]
                        || word(b, 5) != view[1]
                    {
                        return Ok(Answer::error(4));
                    }
                    if self.m.seq != 0 {
                        return Ok(Answer::error(5));
                    }
                    self.m.prepare().map_err(|e| {
                        log(format_args!("GLENDA:TOOL prepare {e}"));
                        -59
                    })?;
                } else if proto == 1 && (word(b, 2) != w[3] || word(b, 3) != w[4]) {
                    return Ok(Answer::error(4));
                }
                let (rc, child) = self.command(
                    16,
                    tag,
                    proto,
                    op as u64,
                    word(b, 1).checked_add(1).ok_or(-8)?,
                )?;
                if rc != 0 {
                    return Ok(Answer::error(rc as i64));
                }
                self.pending = Some((proto + 1, child));
                Answer::words(&[word(b, 0), word(b, 1)])
            }
            (2, 1) => {
                let mut q = w;
                q[0] = 7;
                q[2] = AUDIT;
                q[5] = self.m.seq;
                let (rc, v) = self.m.exchange(q).map_err(|_| -56)?;
                if rc != 0 {
                    return Ok(Answer::error(rc as i64));
                }
                Answer::words(&[w[3], v[3], v[1], v[0], 0, 0])
            }
            (2, 2) => {
                if word(b, 2) != self.m.seq {
                    return Ok(Answer::error(4));
                }
                self.m.start().map_err(|_| -57)?;
                Ok(Answer::value(self.m.seq))
            }
            (4, 1) => {
                let n = u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
                if !(1..=65536).contains(&n) {
                    return Ok(Answer::error(1));
                }
                let offset = word(&b[12..], 0) as usize;
                if word(&b[4..], 0) != 0 || offset > self.heap.len() || n > self.heap.len() - offset
                {
                    return Ok(Answer::error(-3));
                }
                let mut tap = CONSOLE.lock();
                let count = n.min(tap.len - tap.cursor);
                self.heap[offset..offset + count]
                    .copy_from_slice(&tap.data[tap.cursor..tap.cursor + count]);
                tap.cursor += count;
                self.bytes += count;
                Ok(Answer::value(count as u64))
            }
            (1, 5) | (2, 7) | (3, 3) | (4, 4) => {
                let (rc, _) = self.command(18, tag, 0, 0, 0)?;
                Ok(Answer::error(rc as i64))
            }
            _ => Ok(Answer::error(3)),
        }
    }
}
