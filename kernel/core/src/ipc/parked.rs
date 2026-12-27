//! Single delivered request from a private, one-deep local sender.
//! No borrowed Space, pointer into a ring, grant or callable entry escapes.
//! Only the supervisor holding the Reply namespace may resume or terminate it.
use super::*;

#[must_use]
pub(crate) struct Parked<const C: usize> {
    sender: u64,
    receiver: u64,
    send: (u64, View),
    recv: (u64, View),
    request: Request,
    ack: u64,
    epoch: u64,
    event: u64,
    notify: [u64; 3],
}

impl<const C: usize> Channel<'_, 8, C> {
    // Validation errors retain the channel: the caller must either abort or
    // finish the accepted operation. Success moves the lease and seals it.
    pub(crate) fn park<const D: usize>(
        &mut self,
        h: u64,
        r: Receiver<D>,
        id: u64,
    ) -> Result<Parked<C>, i64> {
        if self.closed
            || self.capacity != 1
            || self.imported.is_some()
            || self.sender.identity() == 0
            || r.space.identity() == 0
            || self.used() != 1
            || self.tail != self.ack
            || self.queues[0].queued != 0
            || self.completion.last != 0
            || self.last_wait != 0
            || self.direct.is_some()
            || self.accepting.is_some()
            || !self.calls.unbound()
            || *self.replies != id
        {
            return Err(BUSY);
        }
        let i = self.delivered(r, id)?;
        self.sender
            .validate_lease(self.requests[i].lease, h, SEND)?;
        let send = access(self.sender, h, 6, self.oid, SEND)?;
        if send.tag != word(&self.requests[i].receive, 8) {
            return Err(DENIED);
        }
        let p = Parked {
            sender: self.sender.identity(),
            receiver: r.space.identity(),
            send: (h, send),
            recv: (r.h, r.space.lookup(r.h)?),
            request: core::mem::replace(&mut self.requests[i], EMPTY),
            epoch: self.epoch,
            ack: self.ack,
            event: self.event_seq,
            notify: [
                self.completion.oid,
                self.completion.seq,
                self.completion.bits,
            ],
        };
        self.closed = true;
        self.head = self.ack;
        Ok(p)
    }
}

impl<const C: usize> Parked<C> {
    pub(crate) fn id(&self) -> u64 {
        word(&self.request.receive, 0)
    }
    pub(crate) fn resume<'a, const D: usize>(
        slot: &mut Option<Self>,
        sender: &'a mut Space<C>,
        replies: &'a mut u64,
        r: Receiver<D>,
    ) -> Result<Channel<'a, 8, C>, i64> {
        let p = slot.as_ref().ok_or(STALE)?;
        if p.sender != sender.identity()
            || *replies != p.id()
            || p.receiver != r.space.identity()
            || p.recv.0 != r.h
            || !matches!(p.request.state,State::Delivered{principal,instance,..} if principal==r.principal && instance==r.instance)
        {
            return Err(STALE);
        }
        sender.validate_lease(p.request.lease, p.send.0, SEND)?;
        if sender.lookup(p.send.0)? != p.send.1 || r.space.lookup(r.h)? != p.recv.1 {
            return Err(DENIED);
        }
        let mut ch = Channel::new(
            sender,
            word(&p.request.receive, 24),
            p.send.1.oid,
            p.epoch,
            replies,
            1,
            p.notify[0],
        )?;
        ch.authorize(r, RECV)?;
        ch.ack = p.ack;
        ch.tail = p.ack;
        ch.head = p.ack + 1;
        ch.event_seq = p.event;
        ch.completion.seq = p.notify[1];
        ch.completion.bits = p.notify[2];
        ch.requests[0] = slot.take().unwrap().request;
        Ok(ch)
    }
    /// Both rings are being destroyed by the owning supervisor, never resumed.
    /// Even if the peer exited or either branch was revoked the SEND must drain.
    pub(crate) fn retire(slot: &mut Option<Self>, sender: &mut Space<C>) -> Result<(), i64> {
        let p = slot.as_ref().ok_or(STALE)?;
        if sender.identity() != p.sender {
            return Err(STALE);
        }
        sender.complete(p.request.lease)?;
        *slot = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_flight_revoke_peer_exit_and_resume() {
        assert!(core::mem::size_of::<Parked<16>>() <= 384);
        for fault in 0..3 {
            let mut s = Space::<16>::new(1);
            s.ensure_instance().unwrap();
            s.install(1, 4, 6, SEND | 2 | 8 | 16, false).unwrap();
            let h = s.derive(1, SEND, 9).unwrap();
            let alternate = s.derive(1, SEND, 9).unwrap();
            let mut d = Space::<8>::new(1);
            let instance = d.ensure_instance().unwrap();
            d.install(1, 4, 6, RECV, false).unwrap();
            let r = Receiver {
                space: &d,
                h: 1,
                principal: 3,
                instance,
            };
            let mut counter = 7;
            let mut c = Channel::<8, 16>::new(&mut s, 11, 4, 1, &mut counter, 1, 5).unwrap();
            let mut sq = [0; 128];
            put(&mut sq, 0, h);
            sq[8] = 17;
            sq[40] = 3;
            assert_eq!(c.submit(1, 0, 1, 0, |_| sq), Reply(0, 1, 1));
            c.take(r, 1, 0, &mut [0; 1024]).unwrap();
            assert!(c.park(alternate, r, 8).is_err());
            let mut slot = Some(c.park(h, r, 8).unwrap());
            assert!(c.park(h, r, 8).is_err());
            assert!(Parked::resume(&mut slot, &mut s, &mut 9, r).is_err());
            assert!(
                Parked::resume(
                    &mut slot,
                    &mut s,
                    &mut counter,
                    Receiver {
                        instance: instance + 1,
                        ..r
                    }
                )
                .is_err()
            );
            if fault == 1 {
                let ticket = s.revoke(7, 1).unwrap();
                assert!(Parked::resume(&mut slot, &mut s, &mut counter, r).is_err());
                assert_eq!(s.progress(7, ticket), Err(AGAIN));
                Parked::retire(&mut slot, &mut s).unwrap();
                s.progress(7, ticket).unwrap();
                s.finish(7, ticket).unwrap();
            } else if fault == 2 {
                d.close(1).unwrap();
                let stale = Receiver {
                    space: &d,
                    h: 1,
                    principal: 3,
                    instance,
                };
                assert!(Parked::resume(&mut slot, &mut s, &mut counter, stale).is_err());
                Parked::retire(&mut slot, &mut s).unwrap();
            } else {
                let mut ch = Parked::resume(&mut slot, &mut s, &mut counter, r).unwrap();
                ch.reply(r, 8, 0, 19, 0, None).unwrap();
                assert_eq!(word(ch.completion(0).unwrap(), 24), 19);
                assert!(ch.reply(r, 8, 0, 19, 0, None).is_err());
                ch.ack(1, 1).unwrap();
                assert!(Parked::resume(&mut slot, &mut s, &mut counter, r).is_err());
            }
            assert_eq!(Parked::retire(&mut slot, &mut s), Err(STALE));
        }
    }
}
