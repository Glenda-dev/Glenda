//! Direct Call rendezvous (§19). A scheduler supplies protected identities,
//! current runnable targets and exclusive RX aliases under the channel lock.
//! The returned delivery is published before waking the chosen CPU. There
//! is no execution of receiver code on the caller's stack.
use super::*;
use short::Kind;

const BIND: u64 = 1 << 15;
const CTL: u64 = 16;
const WAITERS: usize = 4;

/// Supplied by the active execution record, never decoded from Invoke args.
/// A trusted host passes zero for address_oid, never its CPU root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caller {
    pub thread_oid: u64,
    pub exec_gen: u64,
    pub address_oid: u64,
}

/// Private scheduling key, scoped to the channel. Cannot identify a Short.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AcceptCall(u64);

/// An exclusive alias of a waiting task's control output. A stopped CPU or
/// revoked scheduling permit is excluded by the scheduler, or has until=0.
pub struct CallTarget<'a, const D: usize> {
    pub token: AcceptCall,
    pub receiver: Receiver<'a, D>,
    pub cpu: u32,
    pub until: u64,
    pub output: &'a mut Control,
}

#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallDelivery {
    pub token: AcceptCall,
    pub cpu: u32,
    pub registers: Reply,
}

#[derive(Clone, Copy)]
struct Registration {
    token: AcceptCall,
    principal: u64,
    h: u64,
    head: u64,
    deadline: u64,
}

pub(super) struct Rendezvous {
    space: u64,
    generation: u64,
    waiters: [Option<Registration>; WAITERS],
}

impl Rendezvous {
    pub(super) const fn new() -> Self {
        Self {
            space: 0,
            generation: 0,
            waiters: [None; WAITERS],
        }
    }

    pub(super) fn unbound(&self) -> bool {
        self.generation == 0 && self.idle()
    }
    pub(super) fn idle(&self) -> bool {
        self.waiters.iter().all(Option::is_none)
    }

    pub(super) fn waiting(&self, principal: u64) -> bool {
        self.waiters
            .iter()
            .flatten()
            .any(|w| w.principal == principal)
    }

    pub(super) fn authorize<const D: usize>(&self, r: Receiver<D>) -> Result<(), i64> {
        if self.generation != 0 {
            if self.space != r.space.identity() {
                return Err(DENIED);
            }
            if self.generation != r.instance {
                return Err(STALE);
            }
        }
        Ok(())
    }
}

impl<const N: usize, const C: usize> Channel<'_, N, C> {
    /// BindReceiver. The protected object registry resolves space_h to the
    /// supplied (object ID, space); no userspace pointer is accepted.
    pub fn bind_receiver<const M: usize, const D: usize>(
        &mut self,
        manager: &Space<M>,
        endpoint_h: u64,
        space_h: u64,
        space_oid: u64,
        receiver: &mut Space<D>,
    ) -> Result<Reply, i64> {
        access(manager, endpoint_h, 6, self.oid, CTL | BIND)?;
        access(manager, space_h, 4, space_oid, BIND)?;
        if manager.partition() != self.sender.partition()
            || receiver.partition() != self.sender.partition()
        {
            return Err(DENIED);
        }
        if self.closed {
            return Err(CLOSED);
        }
        if self.head != self.tail
            || self.direct_active()
            || self.accepting.is_some()
            || !self.calls.idle()
        {
            return Err(BUSY);
        }
        let generation = self.calls.generation.checked_add(1).ok_or(EXHAUSTED)?;
        self.calls.space = receiver.ensure_instance()?;
        self.calls.generation = generation;
        Ok(Reply(0, generation, 0))
    }

    pub fn accept_call<const D: usize>(
        &mut self,
        r: Receiver<D>,
        deadline: u64,
        now: u64,
    ) -> Result<AcceptCall, i64> {
        self.authorize(r, RECV)?;
        if self.calls.generation == 0 {
            return Err(DENIED);
        }
        if self.closed {
            return Err(CLOSED);
        }
        if self.queues[0].first.is_some() || deadline == 0 {
            return Err(AGAIN);
        }
        if expired(deadline, now) {
            return Err(TIMEOUT);
        }
        if self.calls.waiting(r.principal)
            || self.accepting.is_some_and(|w| w.principal == r.principal)
        {
            return Err(BUSY);
        }
        let free = self
            .calls
            .waiters
            .iter_mut()
            .find(|w| w.is_none())
            .ok_or(NO_RESOURCE)?;
        self.last_wait = self.last_wait.checked_add(1).ok_or(EXHAUSTED)?;
        let token = AcceptCall(self.last_wait);
        *free = Some(Registration {
            token,
            principal: r.principal,
            h: r.h,
            head: self.head,
            deadline,
        });
        Ok(token)
    }

    /// A changed head also detects work already cancelled or taken by a peer.
    pub fn poll_accept_call(
        &mut self,
        token: AcceptCall,
        now: u64,
        cancel: bool,
    ) -> Result<Option<i64>, i64> {
        let slot = self
            .calls
            .waiters
            .iter_mut()
            .find(|w| w.is_some_and(|w| w.token == token))
            .ok_or(STALE)?;
        let w = slot.unwrap();
        let status = if self.closed {
            CLOSED
        } else if self.head != w.head {
            AGAIN
        } else if expired(w.deadline, now) {
            TIMEOUT
        } else if cancel {
            CANCELLED
        } else {
            return Ok(None);
        };
        *slot = None;
        Ok(Some(status))
    }

    /// The targets are the scheduler's current complete eligibility snapshot.
    /// Registration order wins even if the CPU list is supplied in reverse.
    /// Ordinary ring occupancy is immaterial, but older ordered work wins.
    pub fn call<const D: usize>(
        &mut self,
        h: u64,
        args: [u64; 4],
        caller: Caller,
        now: u64,
        targets: &mut [CallTarget<D>],
    ) -> Result<CallDelivery, i64> {
        let v = access(self.sender, h, 6, self.oid, SEND)?;
        if caller.thread_oid == 0 || caller.exec_gen == 0 {
            return Err(INVALID);
        }
        if args[0] > u32::MAX as u64 {
            return Err(RANGE);
        }
        if self.direct.is_some() {
            return Err(BUSY);
        }
        if self.closed {
            return Err(CLOSED);
        }
        if self.queues[0].first.is_some() {
            return Err(AGAIN);
        }
        let (index, target) = self
            .calls
            .waiters
            .iter()
            .enumerate()
            .filter_map(|(index, w)| {
                let w = w.as_ref()?;
                if self.head != w.head || expired(w.deadline, now) {
                    return None;
                }
                let target = targets.iter().position(|t| {
                    let r = t.receiver;
                    t.token == w.token
                        && r.principal == w.principal
                        && r.h == w.h
                        && t.until != 0
                        && !expired(t.until, now)
                        && self.authorize(r, RECV).is_ok()
                })?;
                Some((index, target, w.token))
            })
            .min_by_key(|&(_, _, token)| token)
            .map(|(index, target, _)| (index, &mut targets[target]))
            .ok_or(AGAIN)?;
        // Last fallible step. The reply sequence is monotonic across the
        // sending thread's epochs; a Call ID uses the same fresh number in
        // a separate, thread-owned namespace.
        let id = self.reserve_direct(h, target.receiver, Kind::Call(caller))?;
        self.calls.waiters[index] = None;
        let output = &mut *target.output;
        output.fill(0);
        output[..8].copy_from_slice(b"GIC1\x01\0\0\0");
        output[8..12].copy_from_slice(&0x615u32.to_le_bytes());
        output[12..14].copy_from_slice(&128u16.to_le_bytes());
        output[14] = 1;
        let record = [
            id,
            v.tag,
            self.principal,
            self.sender.partition(),
            caller.thread_oid,
            caller.exec_gen,
            caller.address_oid,
            self.calls.generation,
            args[0],
            args[1],
            args[2],
            args[3],
        ];
        for (i, value) in record.into_iter().enumerate() {
            put(output, 32 + 8 * i, value);
        }
        Ok(CallDelivery {
            token: target.token,
            cpu: target.cpu,
            registers: Reply(0, id, args[0]),
        })
    }

    fn caller_slot(&mut self, caller: Caller) -> Result<&mut short::Flight, i64> {
        self.direct
            .as_mut()
            .filter(|f| !f.abandoned && f.kind == Kind::Call(caller))
            .ok_or(STALE)
    }

    pub fn resume_call(&mut self, caller: Caller) -> Result<Reply, i64> {
        let f = self.caller_slot(caller)?;
        if f.pending {
            return Err(STALE);
        }
        if let Some(result) = f.result {
            self.direct = None;
            return Ok(result);
        }
        f.pending = true;
        Ok(Reply(-16, f.id, 2))
    }

    fn pending_call(
        &mut self,
        caller: Caller,
        epoch: u64,
        id: u64,
    ) -> Result<&mut short::Flight, i64> {
        if epoch != self.epoch {
            return Err(STALE);
        }
        let f = self.caller_slot(caller)?;
        if !f.pending || id != f.id {
            return Err(STALE);
        }
        Ok(f)
    }

    pub fn cancel_call(&mut self, caller: Caller, epoch: u64, id: u64) -> Result<(), i64> {
        let f = self.pending_call(caller, epoch, id)?;
        if f.result.is_some() {
            return Err(STALE);
        }
        f.cancel = true;
        Ok(())
    }

    /// None asks the scheduler to sleep and retry under the same ownership.
    /// Only a terminal result, including an error, consumes the flight.
    pub fn collect_call(
        &mut self,
        caller: Caller,
        epoch: u64,
        id: u64,
        deadline: u64,
        now: u64,
    ) -> Result<Option<Reply>, i64> {
        let f = self.pending_call(caller, epoch, id)?;
        if let Some(result) = f.result {
            self.direct = None;
            return Ok(Some(result));
        }
        if deadline == 0 {
            return Err(AGAIN);
        }
        if expired(deadline, now) {
            return Err(TIMEOUT);
        }
        Ok(None)
    }

    /// Once a thread exits, no wakeup or result may reach its replacement.
    /// Retain the delivery lease until the service settles or is terminated.
    pub fn abandon_call(&mut self, caller: Caller) -> Result<(), i64> {
        let f = self.caller_slot(caller)?;
        if f.result.is_some() {
            self.direct = None;
        } else {
            f.cancel = true;
            f.abandoned = true;
        }
        Ok(())
    }

    /// Called by thread teardown under endpoint ownership. Authorization
    /// can already have been revoked, so use the protected bound identity.
    /// Never redeliver accepted work whose business outcome is unknown.
    pub fn retire_receiver<const D: usize>(&mut self, r: Receiver<D>) -> Result<(), i64> {
        if self.calls.generation == 0 || r.principal == 0 {
            return Err(DENIED);
        }
        self.calls.authorize(r)?;
        for slot in &mut self.calls.waiters {
            if slot.is_some_and(|w| w.principal == r.principal) {
                *slot = None;
            }
        }
        if self.accepting.is_some_and(|w| w.principal == r.principal) {
            self.accepting = None;
        }
        if self.direct.is_some_and(|f| {
            f.result.is_none() && f.principal == r.principal && f.instance == r.instance
        }) {
            self.finish_direct(Reply::error(UNKNOWN));
        }
        for index in 0..N {
            if matches!(self.requests[index].state,
                State::Delivered {principal,instance,..} if principal == r.principal && instance == r.instance)
            {
                self.publish(index, Reply::error(UNKNOWN), &[]);
            }
        }
        Ok(())
    }
}

/// Firmware smoke test with the same tagged SEND capability as the normal
/// queue and Short exercise. This checks a protected CPU-local transition;
/// no claim about remote CPU scheduling is implied.
#[inline(never)]
pub(super) fn exercise(
    channel: &mut Channel<16, 16>,
    h: u64,
    receiver: &mut Space<2>,
) -> Result<(), i64> {
    let mut manager = Space::<4>::new(7);
    manager.install(1, 4, 6, CTL | BIND, false)?;
    manager.install(2, 6, 4, BIND, false)?;
    let generation = channel.bind_receiver(&manager, 1, 2, 6, receiver)?.1;
    let r = Receiver {
        space: receiver,
        h: 1,
        principal: 12,
        instance: generation,
    };
    let caller = Caller {
        thread_oid: 10,
        exec_gen: 2,
        address_oid: 8,
    };
    let (head, ack, tail, event) = channel.cursors();
    for early in [false, true] {
        let mut output = [0xa5; 1024];
        let token = channel.accept_call(r, u64::MAX, 0)?;
        let delivery = channel.call(
            h,
            [7, 11, 22, 33],
            caller,
            0,
            &mut [CallTarget {
                token,
                receiver: r,
                cpu: 0,
                until: u64::MAX,
                output: &mut output,
            }],
        )?;
        let Reply(_, id, _) = delivery.registers;
        let expected = [id, 9, 11, 7, 10, 2, 8, generation, 7, 11, 22, 33];
        if delivery.registers != Reply(0, id, 7)
            || id == 0
            || delivery.token != token
            || delivery.cpu != 0
            || half(&output, 8) != 0x615
            || half(&output, 12) != 128
            || output[14] != 1
            || !zero(&output[15..32])
            || !zero(&output[128..])
            || expected
                .into_iter()
                .enumerate()
                .any(|(i, v)| word(&output, 32 + 8 * i) != v)
        {
            return Err(INVALID);
        }
        if early && channel.resume_call(caller)? != Reply(-16, id, 2) {
            return Err(INVALID);
        }
        channel.reply(r, id, 0, 66, 0, None)?;
        let result = if early {
            channel.collect_call(caller, 1, id, 0, 0)?.ok_or(INVALID)?
        } else {
            channel.resume_call(caller)?
        };
        if result != Reply(0, 0, 66)
            || channel.collect_call(caller, 1, id, 0, 0) != Err(STALE)
            || channel.cursors() != (head, ack, tail, event + u64::from(early))
        {
            return Err(INVALID);
        }
    }
    Ok(())
}
