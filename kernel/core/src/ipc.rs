//! Sequential IPC transitions for one sending thread and one endpoint.
//! Run under exclusive ownership of the thread, endpoint and relevant spaces.
//! All input bytes are bounded kernel snapshots. The architecture adapter must
//! acquire shared input, publish RX changes with release, then wake sleepers.
//! Principal, instance and object IDs here come from trusted kernel context.

use crate::{
    cspace::{AGAIN, BUSY, EXHAUSTED, NO_RESOURCE, STALE, Space, View},
    invoke::{DENIED, INVALID, RANGE, Reply, UNSUPPORTED, WRONG_TYPE},
};

mod call;
pub(crate) mod parked;
pub use call::{AcceptCall, CallDelivery, CallTarget, Caller};
pub mod native;
mod short;
pub use short::Accept;

const SEND: u64 = 1 << 10;
const RECV: u64 = 1 << 11;
const SIGNAL: u64 = 1 << 12;
const WAIT: u64 = 1 << 13;
const TIMEOUT: i64 = -12;
const CANCELLED: i64 = -13;
const CLOSED: i64 = -15;
const UNKNOWN: i64 = -20;
const BAD_ABI: i64 = -18;

pub type Record = [u8; 128];
pub type Control = [u8; 1024];

fn word(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn half(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn put(b: &mut [u8], i: usize, v: u64) {
    b[i..i + 8].copy_from_slice(&v.to_le_bytes())
}
fn zero(b: &[u8]) -> bool {
    b.iter().all(|&v| v == 0)
}
fn expired(deadline: u64, now: u64) -> bool {
    !matches!(deadline, 0 | u64::MAX) && deadline <= now
}

fn access<const C: usize>(
    space: &Space<C>,
    h: u64,
    ty: u16,
    oid: u64,
    rights: u64,
) -> Result<View, i64> {
    let v = space.lookup(h)?;
    if v.ty != ty {
        return Err(WRONG_TYPE);
    }
    if v.oid != oid || v.rights & rights != rights {
        return Err(DENIED);
    }
    Ok(v)
}

fn validate(s: &Record) -> Result<(), i64> {
    let len = half(s, 44) as usize;
    let caps = half(s, 36) as usize;
    let buffers = half(s, 38) as usize;
    if len > 64 || caps > 16 || caps + buffers > 64 {
        return Err(RANGE);
    }
    if word(s, 8) == 0 || !zero(&s[46..64]) || !zero(&s[64 + len..]) {
        return Err(INVALID);
    }
    if caps + buffers != 0 {
        if word(s, 24) == 0 {
            return Err(INVALID);
        }
        if s[32] & 63 != 0 {
            return Err(RANGE);
        }
        return Err(UNSUPPORTED);
    }
    if !zero(&s[24..36]) {
        return Err(INVALID);
    }
    Ok(())
}

fn reply_bytes(length: u64, input: Option<&Control>) -> Result<&[u8], i64> {
    if length == 0 {
        return Ok(&[]);
    }
    if length > 64 {
        return Err(RANGE);
    }
    let b = input.ok_or(BAD_ABI)?;
    let end = 32 + length as usize;
    if &b[..8] != b"GIC1\x01\0\0\0"
        || b[8..12] != 0x602u32.to_le_bytes()
        || half(b, 12) as usize != end
        || half(b, 14) as u64 != length
    {
        return Err(BAD_ABI);
    }
    if !zero(&b[24..32]) || !zero(&b[end..]) {
        return Err(INVALID);
    }
    Ok(&b[32..end])
}

#[derive(Clone, Copy)]
struct Waiter {
    id: u64,
    mask: u64,
    deadline: u64,
    result: Option<Reply>,
}

/// A ready waiter retains its result until the scheduler consumes it. The
/// registration token is private to the kernel and never an ABI credential.
pub struct Notification<const W: usize> {
    oid: u64,
    bits: u64,
    seq: u64,
    last: u64,
    waiters: [Option<Waiter>; W],
}

impl<const W: usize> Notification<W> {
    pub const fn new(oid: u64) -> Self {
        Self {
            oid,
            bits: 0,
            seq: 1,
            last: 0,
            waiters: [None; W],
        }
    }

    fn consume(&mut self, mask: u64) -> Reply {
        let hits = self.bits & mask;
        self.bits &= !hits;
        Reply(0, hits, self.seq)
    }

    fn publish(&mut self, mask: u64) {
        self.bits |= mask;
        self.seq += 1;
        for i in 0..W {
            if let Some(mut w) = self.waiters[i]
                && w.result.is_none()
            {
                w.result = Some(self.consume(w.mask));
                self.waiters[i] = Some(w);
            }
        }
    }

    /// allowed is the trusted restriction attached to this SIGNAL grant.
    pub fn signal<const C: usize>(
        &mut self,
        space: &Space<C>,
        h: u64,
        allowed: u64,
        mask: u64,
    ) -> Result<u64, i64> {
        self.check_signal(space, h, allowed, mask)?;
        self.publish(mask);
        Ok(self.seq)
    }

    pub(crate) fn check_signal<const C: usize>(
        &self,
        space: &Space<C>,
        h: u64,
        allowed: u64,
        mask: u64,
    ) -> Result<(), i64> {
        access(space, h, 7, self.oid, SIGNAL)?;
        if mask == 0 {
            return Err(INVALID);
        }
        if mask & !allowed != 0 {
            return Err(DENIED);
        }
        if self.seq == u64::MAX {
            return Err(EXHAUSTED);
        }
        Ok(())
    }

    pub fn peek<const C: usize>(&self, space: &Space<C>, h: u64) -> Result<Reply, i64> {
        access(space, h, 7, self.oid, WAIT)?;
        Ok(Reply(0, self.bits, self.seq))
    }

    pub fn wait<const C: usize>(
        &mut self,
        space: &Space<C>,
        h: u64,
        observed: u64,
        mask: u64,
        deadline: u64,
        now: u64,
    ) -> Result<Wait, i64> {
        access(space, h, 7, self.oid, WAIT)?;
        if mask == 0 {
            return Err(INVALID);
        }
        if self.seq != observed || self.bits & mask != 0 {
            return Ok(Wait::Ready(self.consume(mask)));
        }
        if deadline == 0 {
            return Err(AGAIN);
        }
        if expired(deadline, now) {
            return Err(TIMEOUT);
        }
        let slot = self
            .waiters
            .iter_mut()
            .find(|w| w.is_none())
            .ok_or(NO_RESOURCE)?;
        self.last = self.last.checked_add(1).ok_or(EXHAUSTED)?;
        *slot = Some(Waiter {
            id: self.last,
            mask,
            deadline,
            result: None,
        });
        Ok(Wait::Sleeping(self.last))
    }

    pub fn resume(&mut self, id: u64, now: u64, cancel: bool) -> Result<Reply, i64> {
        let slot = self
            .waiters
            .iter_mut()
            .find(|w| w.is_some_and(|w| w.id == id))
            .ok_or(STALE)?;
        let w = slot.unwrap();
        let result = if let Some(r) = w.result {
            r
        } else if cancel {
            Reply::error(CANCELLED)
        } else if expired(w.deadline, now) {
            Reply::error(TIMEOUT)
        } else {
            return Err(AGAIN);
        };
        *slot = None;
        Ok(result)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Wait {
    Ready(Reply),
    Sleeping(u64),
}

#[derive(Clone, Copy)]
pub struct Receiver<'a, const C: usize> {
    pub space: &'a Space<C>,
    pub h: u64,
    pub principal: u64,
    pub instance: u64,
}

#[derive(Clone, Copy)]
enum State {
    Free,
    Queued {
        prev: Option<usize>,
        next: Option<usize>,
    },
    Delivered {
        principal: u64,
        instance: u64,
        cancel: bool,
    },
    Published,
}

#[derive(Clone, Copy)]
struct Request {
    route: usize,
    cookie: u64,
    lease: u64,
    receive: Record,
    state: State,
}

const EMPTY: Request = Request {
    route: 0,
    cookie: 0,
    lease: 0,
    receive: [0; 128],
    state: State::Free,
};

// Request storage, completion credit and cookie uniqueness belong to
// the sender. Each authorized endpoint has independent FIFO links and
// occupancy. Do not put the two sets of write-hot cursors in one line.
#[repr(align(128))]
#[derive(Clone, Copy, Default)]
struct Fifo {
    first: Option<usize>,
    last: Option<usize>,
    queued: usize,
}

/// Keep the reply namespace across every epoch and endpoint incarnation.
/// A channel borrows this counter exclusively for its lifetime.
pub struct Channel<'a, const N: usize, const C: usize> {
    sender: &'a mut Space<C>,
    imported: Option<(u64, u64)>,
    principal: u64,
    oid: u64,
    epoch: u64,
    replies: &'a mut u64,
    capacity: usize,
    ordinary: Option<u64>,
    queues: [Fifo; 2],
    requests: [Request; N],
    // Sorted by cookie, including published entries until cumulative Ack.
    index: [usize; N],
    cq: [Record; N],
    head: u64,
    ack: u64,
    tail: u64,
    event_seq: u64,
    closed: bool,
    completion: Notification<4>,
    direct: Option<short::Flight>,
    calls: call::Rendezvous,
    accepting: Option<short::Registration>,
    last_wait: u64,
}

impl<'a, const N: usize, const C: usize> Channel<'a, N, C> {
    pub fn new(
        sender: &'a mut Space<C>,
        principal: u64,
        oid: u64,
        epoch: u64,
        replies: &'a mut u64,
        capacity: usize,
        notify_oid: u64,
    ) -> Result<Self, i64> {
        if !N.is_power_of_two() || !(8..=4096).contains(&N) || !(1..=N).contains(&capacity) {
            return Err(RANGE);
        }
        if [principal, oid, epoch, notify_oid].contains(&0) {
            return Err(INVALID);
        }
        Ok(Self {
            sender,
            imported: None,
            principal,
            oid,
            epoch,
            replies,
            capacity,
            ordinary: None,
            queues: [Fifo::default(); 2],
            requests: [EMPTY; N],
            index: [0; N],
            cq: [[0; 128]; N],
            head: 0,
            ack: 0,
            tail: 0,
            event_seq: 1,
            closed: false,
            completion: Notification::new(notify_oid),
            direct: None,
            calls: call::Rendezvous::new(),
            accepting: None,
            last_wait: 0,
        })
    }

    // Only a fresh channel scoped to one imported SEND may cross the
    // ordinary partition check. Borrow the proof through reply and Ack.
    pub(crate) fn bind_import(
        &mut self,
        proof: &'a mut crate::cspace::ImportedSend,
    ) -> Result<(), i64> {
        if self.capacity != 1
            || self.head != 0
            || self.imported.is_some()
            || self.closed
            || self.direct_active()
        {
            return Err(BUSY);
        }
        self.imported = Some(proof.authorize(self.sender, self.principal, self.oid)?);
        Ok(())
    }

    // Protected carrier checks must use the active sender, even while
    // this channel owns its exclusive submission lease.
    pub(crate) fn sender_authority(&self) -> &Space<C> {
        self.sender
    }

    pub fn cursors(&self) -> (u64, u64, u64, u64) {
        (self.head, self.ack, self.tail, self.event_seq)
    }
    pub fn completion(&self, s: u64) -> Option<&Record> {
        (self.ack..self.tail)
            .contains(&s)
            .then(|| &self.cq[s as usize & (N - 1)])
    }

    pub fn wait_completion(
        &mut self,
        h: u64,
        observed: u64,
        deadline: u64,
        now: u64,
    ) -> Result<Wait, i64> {
        self.completion
            .wait(self.sender, h, observed, 1, deadline, now)
    }
    pub fn resume_completion(&mut self, id: u64, now: u64, cancel: bool) -> Result<Reply, i64> {
        self.completion.resume(id, now, cancel)
    }

    fn used(&self) -> usize {
        (self.head - self.ack) as usize
    }
    fn find(&self, cookie: u64) -> Result<usize, usize> {
        self.index[..self.used()].binary_search_by_key(&cookie, |&i| self.requests[i].cookie)
    }

    /// snapshot receives a physical ring index. Stop reading at the first
    /// rejection, including when the published prefix crosses slot zero.
    pub fn submit(
        &mut self,
        epoch: u64,
        first: u64,
        count: u64,
        now: u64,
        mut snapshot: impl FnMut(usize) -> Record,
    ) -> Reply {
        if epoch != self.epoch {
            return Reply::error(STALE);
        }
        if first != self.head {
            return Reply(AGAIN, 0, self.head);
        }
        if !(1..=N as u64).contains(&count) {
            return Reply(RANGE, 0, self.head);
        }
        for accepted in 0..count {
            let s = snapshot(self.head as usize & (N - 1));
            if let Err(e) = self.enqueue(s, now) {
                return Reply(e, accepted, self.head);
            }
        }
        Reply(0, count, self.head)
    }

    fn route(&self, oid: u64) -> Result<usize, i64> {
        if oid == self.oid {
            Ok(0)
        } else if self.ordinary == Some(oid) {
            Ok(1)
        } else {
            Err(DENIED)
        }
    }

    fn enqueue(&mut self, s: Record, now: u64) -> Result<(), i64> {
        let h = word(&s, 0);
        if self
            .imported
            .is_some_and(|(_, handle)| self.head != 0 || h != handle)
        {
            return Err(DENIED);
        }
        let v = self.sender.lookup(h)?;
        if v.ty != 6 {
            return Err(WRONG_TYPE);
        }
        if v.rights & SEND == 0 {
            return Err(DENIED);
        }
        let route = self.route(v.oid)?;
        validate(&s)?;
        let cookie = word(&s, 8);
        let Err(pos) = self.find(cookie) else {
            return Err(BUSY);
        };
        if self.closed {
            return Err(CLOSED);
        }
        if expired(word(&s, 16), now) {
            return Err(TIMEOUT);
        }
        let used = self.used();
        if used == N || self.queues[route].queued == self.capacity {
            return Err(AGAIN);
        }
        let reserved = self.head - self.tail;
        let signals = reserved + u64::from(self.direct_active());
        if self.head == u64::MAX
            || u64::MAX - self.event_seq <= signals
            || u64::MAX - self.completion.seq <= signals
        {
            return Err(EXHAUSTED);
        }
        let id = self.replies.checked_add(1).ok_or(EXHAUSTED)?;
        let i = self
            .requests
            .iter()
            .position(|r| matches!(r.state, State::Free))
            .ok_or(NO_RESOURCE)?;
        let mut receive = [0; 128];
        put(&mut receive, 0, id);
        put(&mut receive, 8, v.tag);
        put(&mut receive, 16, word(&s, 16));
        put(&mut receive, 24, self.principal);
        receive[32..36].copy_from_slice(&s[40..44]);
        receive[40..42].copy_from_slice(&s[44..46]);
        put(&mut receive, 48, self.sender.partition());
        receive[64..].copy_from_slice(&s[64..]);
        let lease = self.sender.admit(h, SEND)?;
        *self.replies = id;
        self.requests[i] = Request {
            route,
            cookie,
            lease,
            receive,
            state: State::Queued {
                prev: self.queues[route].last,
                next: None,
            },
        };
        if let Some(last) = self.queues[route].last {
            if let State::Queued { next, .. } = &mut self.requests[last].state {
                *next = Some(i)
            }
        } else {
            self.queues[route].first = Some(i)
        }
        self.queues[route].last = Some(i);
        self.queues[route].queued += 1;
        self.index.copy_within(pos..used, pos + 1);
        self.index[pos] = i;
        self.head += 1;
        Ok(())
    }

    fn unlink(&mut self, i: usize) {
        let State::Queued { prev, next } = self.requests[i].state else {
            return;
        };
        let route = self.requests[i].route;
        if let Some(p) = prev {
            if let State::Queued { next: n, .. } = &mut self.requests[p].state {
                *n = next
            }
        } else {
            self.queues[route].first = next
        }
        if let Some(n) = next {
            if let State::Queued { prev: p, .. } = &mut self.requests[n].state {
                *p = prev
            }
        } else {
            self.queues[route].last = prev
        }
        self.queues[route].queued -= 1;
    }

    fn publish(&mut self, i: usize, Reply(status, business, value): Reply, data: &[u8]) {
        self.unlink(i);
        let r = &mut self.requests[i];
        let mut out = [0; 128];
        put(&mut out, 0, r.cookie);
        put(&mut out, 8, status as u64);
        if status == 0 {
            put(&mut out, 16, business);
            put(&mut out, 24, value);
            out[40] = data.len() as u8;
            out[64..64 + data.len()].copy_from_slice(data);
        }
        put(&mut out, 32, self.tail + 1);
        put(&mut out, 48, self.epoch);
        self.sender
            .complete(r.lease)
            .expect("unique live SEND lease");
        r.state = State::Published;
        self.cq[self.tail as usize & (N - 1)] = out;
        self.tail += 1;
        self.event_seq += 1;
        self.completion.publish(1);
    }

    pub fn ack(&mut self, epoch: u64, new: u64) -> Result<Reply, i64> {
        if epoch != self.epoch {
            return Err(STALE);
        }
        if !(self.ack..=self.tail).contains(&new) {
            return Err(RANGE);
        }
        while self.ack < new {
            let cookie = word(&self.cq[self.ack as usize & (N - 1)], 0);
            let pos = self.find(cookie).expect("published cookie");
            self.requests[self.index[pos]] = EMPTY;
            let used = self.used();
            self.index.copy_within(pos + 1..used, pos);
            self.ack += 1;
        }
        Ok(Reply(0, new, self.tail))
    }

    pub fn cancel(&mut self, epoch: u64, cookie: u64) -> Result<(), i64> {
        if epoch != self.epoch {
            return Err(STALE);
        }
        let i = self.index[self.find(cookie).map_err(|_| STALE)?];
        match &mut self.requests[i].state {
            State::Queued { .. } => self.publish(i, Reply::error(CANCELLED), &[]),
            State::Delivered { cancel, .. } => *cancel = true,
            _ => return Err(STALE),
        }
        Ok(())
    }

    pub fn expire(&mut self, now: u64) {
        for i in 0..N {
            if expired(word(&self.requests[i].receive, 16), now) {
                match &mut self.requests[i].state {
                    State::Queued { .. } => self.publish(i, Reply::error(TIMEOUT), &[]),
                    State::Delivered { cancel, .. } => *cancel = true,
                    _ => (),
                }
            }
        }
    }

    fn authorize<const D: usize>(&self, r: Receiver<D>, rights: u64) -> Result<(), i64> {
        if self.receiver_route(r, rights)? != 0 {
            return Err(DENIED);
        }
        Ok(())
    }

    // Ordinary endpoints share only the protected receiver instance.
    // Short and Call continue to authorize the original endpoint alone.
    fn receiver_route<const D: usize>(&self, r: Receiver<D>, rights: u64) -> Result<usize, i64> {
        let v = r.space.lookup(r.h)?;
        if v.ty != 6 {
            return Err(WRONG_TYPE);
        }
        if v.rights & rights != rights {
            return Err(DENIED);
        }
        let route = self.route(v.oid)?;
        if r.principal == 0
            || r.instance == 0
            || r.space.partition() != self.imported.map_or(self.sender.partition(), |v| v.0)
        {
            return Err(DENIED);
        }
        if rights & RECV != 0 {
            self.calls.authorize(r)?;
        }
        Ok(route)
    }

    /// Nonblocking Take. A scheduler can retry after an empty result.
    pub fn take<const D: usize>(
        &mut self,
        r: Receiver<D>,
        max: u64,
        now: u64,
        out: &mut Control,
    ) -> Result<Reply, i64> {
        let route = self.receiver_route(r, RECV)?;
        if !(1..=7).contains(&max) {
            return Err(RANGE);
        }
        if self.closed {
            return Err(CLOSED);
        }
        self.expire(now);
        if self.queues[route].first.is_none() {
            return Err(AGAIN);
        }
        let n = self.queues[route].queued.min(max as usize);
        out.fill(0);
        out[..8].copy_from_slice(b"GIC1\x01\0\0\0");
        out[8..12].copy_from_slice(&0x601u32.to_le_bytes());
        out[12..14].copy_from_slice(&((32 + n * 128) as u16).to_le_bytes());
        out[14] = n as u8;
        for dest in out[32..].as_chunks_mut::<128>().0.iter_mut().take(n) {
            let i = self.queues[route].first.unwrap();
            self.unlink(i);
            let req = &mut self.requests[i];
            req.state = State::Delivered {
                principal: r.principal,
                instance: r.instance,
                cancel: false,
            };
            dest.copy_from_slice(&req.receive);
        }
        Ok(Reply(
            0,
            n as u64,
            self.queues[route].first.is_some() as u64,
        ))
    }

    fn delivered<const D: usize>(&self, r: Receiver<D>, id: u64) -> Result<usize, i64> {
        let receiving = self.receiver_route(r, RECV)?;
        for (i, req) in self.requests.iter().enumerate() {
            if let State::Delivered {
                principal,
                instance,
                ..
            } = req.state
                && word(&req.receive, 0) == id
            {
                if principal != r.principal || req.route != receiving {
                    return Err(DENIED);
                }
                if instance != r.instance {
                    return Err(STALE);
                }
                return Ok(i);
            }
        }
        Err(STALE)
    }

    pub fn check<const D: usize>(&self, r: Receiver<D>, id: u64, now: u64) -> Result<Reply, i64> {
        let route = self.receiver_route(r, RECV)?;
        if route == 0
            && let Some(f) = self.direct_by_id(r, id)?
        {
            return Ok(Reply(0, f.cancel as u64, u64::MAX));
        }
        let req = &self.requests[self.delivered(r, id)?];
        let deadline = word(&req.receive, 16);
        let cancel = matches!(req.state, State::Delivered { cancel: true, .. });
        let bits = if expired(deadline, now) {
            3
        } else {
            cancel as u64
        };
        Ok(Reply(0, bits, deadline))
    }

    pub fn reply<const D: usize>(
        &mut self,
        r: Receiver<D>,
        id: u64,
        business: u64,
        value: u64,
        length: u64,
        input: Option<&Control>,
    ) -> Result<(), i64> {
        let route = self.receiver_route(r, RECV)?;
        if route == 0 && self.direct_by_id(r, id)?.is_some() {
            if length != 0 {
                return Err(INVALID);
            }
            self.finish_direct(Reply(0, business, value));
            return Ok(());
        }
        let data = reply_bytes(length, input)?;
        let i = self.delivered(r, id)?;
        self.publish(i, Reply(0, business, value), data);
        Ok(())
    }

    pub fn abort<const D: usize>(
        &mut self,
        r: Receiver<D>,
        id: u64,
        outcome: u64,
    ) -> Result<(), i64> {
        let route = self.receiver_route(r, RECV)?;
        let status = match outcome {
            1 => CANCELLED,
            2 => UNKNOWN,
            3 => CLOSED,
            _ => return Err(INVALID),
        };
        if route == 0 && self.direct_by_id(r, id)?.is_some() {
            self.finish_direct(Reply::error(status));
            return Ok(());
        }
        let i = self.delivered(r, id)?;
        self.publish(i, Reply::error(status), &[]);
        Ok(())
    }

    /// Close admission and settle queued work. Management ticket creation
    /// and retirement belong to the endpoint owner.
    pub fn begin_shutdown<const D: usize>(&mut self, r: Receiver<D>) -> Result<(), i64> {
        self.authorize(r, 16)?;
        if self.closed {
            return Err(CLOSED);
        }
        self.close_queues();
        Ok(())
    }
    fn close_queues(&mut self) {
        self.closed = true;
        for route in 0..self.queues.len() {
            while let Some(i) = self.queues[route].first {
                self.publish(i, Reply::error(CLOSED), &[])
            }
        }
    }
    pub fn drained(&self) -> bool {
        self.closed
            && self.head == self.tail
            && !self.direct_active()
            && self.accepting.is_none()
            && self.calls.idle()
    }
}

/// Reproduce §13.2 with an actual tagged SEND derivation. No boot grants
/// or live thread queues are changed by this check.
#[inline(never)]
pub fn exercise() -> Result<(), i64> {
    let mut sender = Space::<16>::new(7);
    sender.install(16, 4, 6, SEND | 2 | 16, false)?;
    sender.install(0x41, 5, 7, WAIT, false)?;
    sender.close(0x41)?;
    let h = sender.derive(16, SEND, 9)?;
    sender.install(2, 5, 7, WAIT, false)?;
    let mut receiver = Space::<2>::new(7);
    receiver.install(1, 4, 6, RECV, false)?;
    let r = Receiver {
        space: &receiver,
        h: 1,
        principal: 12,
        instance: 1,
    };
    let mut seq = 0;
    let mut c = Channel::<16, 16>::new(&mut sender, 11, 4, 1, &mut seq, 16, 5)?;
    let mut s = [0; 128];
    s[0] = 0x51;
    s[8] = 17;
    s[40] = 3;
    s[44] = 2;
    s[64..66].copy_from_slice(b"ab");
    if h != 0x51 || c.submit(1, 0, 1, 0, |_| s) != Reply(0, 1, 1) {
        return Err(INVALID);
    }
    let mut b = [0; 1024];
    if c.take(r, 7, 0, &mut b)? != Reply(0, 1, 0)
        || half(&b, 12) != 160
        || word(&b, 40) != 9
        || word(&b, 56) != 11
        || word(&b, 80) != 7
        || b[64] != 3
        || b[72] != 2
        || &b[96..98] != b"ab"
    {
        return Err(INVALID);
    }
    let id = word(&b, 32);
    let Wait::Sleeping(wait) = c.wait_completion(2, 1, u64::MAX, 0)? else {
        return Err(INVALID);
    };
    c.reply(r, id, 0, 2, 0, None)?;
    let mut expected = [0; 128];
    expected[0] = 17;
    expected[24] = 2;
    expected[32] = 1;
    expected[48] = 1;
    if id == 0
        || c.resume_completion(wait, 0, false)? != Reply(0, 1, 2)
        || c.completion(0) != Some(&expected)
        || c.ack(1, 1)? != Reply(0, 1, 1)
        || c.reply(r, id, 0, 2, 0, None) != Err(STALE)
    {
        return Err(INVALID);
    }
    let (head, ack, tail, event) = c.cursors();
    for early_wake in [false, true] {
        let token = c.accept(r, 0, u64::MAX, 0)?;
        let regs = c.short(h, [3, 10, 20, 41], 0, 0, r, token)?;
        let reply = regs[2];
        if reply == 0 || regs != [0, 9, reply, 3, 10, 20] {
            return Err(INVALID);
        }
        if early_wake && c.resume_short()? != Reply(-16, 41, 1) {
            return Err(INVALID);
        }
        c.reply(r, reply, 0, 30, 0, None)?;
        let result = if early_wake {
            c.collect_short(1, 41)?
        } else {
            c.resume_short()?
        };
        if result != Reply(0, 0, 30)
            || c.collect_short(1, 41) != Err(STALE)
            || c.cursors() != (head, ack, tail, event + u64::from(early_wake))
        {
            return Err(INVALID);
        }
    }
    call::exercise(&mut c, h, &mut receiver)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod call_tests;
