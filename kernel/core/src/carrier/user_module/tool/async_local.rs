//! Local 0403 clients only. The issuer's lease remains held across guest
//! backpressure; application and service never receive a kernel reference.
use super::*;

#[must_use]
pub struct Flight {
    owner: u64,
    source: u64,
    lease: Option<crate::cspace::give::Held>,
    slot: Option<Parked<16>>,
}
impl Proxy {
    pub fn begin(
        &mut self,
        c: &Client,
        port: Port<'_>,
        owner: u64,
        op: u32,
        body: &[u8],
    ) -> Result<Flight> {
        if self.outstanding {
            return Err(BUSY);
        }
        if owner != self.owner || op == 0 || body.len() > 56 || c.oid != port.oid()? {
            return Err(DENIED);
        }
        let (Destination::Local(t), Issued::Local(g)) = (&mut self.target, c.grant) else {
            return Err(DENIED);
        };
        let mut lease = Some(t.hold(&mut self.issuer, g)?);
        let result = (|| {
            let h = g.result().0;
            let s = t.local_sender(lease.as_ref().ok_or(STALE)?)?;
            let partition = s.partition();
            let mut ch = Channel::<8, 16>::new(
                s,
                self.principal,
                c.oid,
                1,
                &mut self.replies,
                1,
                self.notify,
            )?;
            let mut sq = [0; 128];
            write(
                &mut sq,
                &[h, 1, 0, 0, 0, u64::from(op) | ((body.len() as u64) << 32)],
            );
            sq[64..64 + body.len()].copy_from_slice(body);
            if ch.submit(1, 0, 1, 0, |_| sq) != Reply(0, 1, 1) {
                return Err(BUSY);
            }
            let mut ctl = [0; 1024];
            if let Err(e) = ch.take(port.0, 1, 0, &mut ctl) {
                ch.cancel(1, 1)?;
                return Err(e);
            }
            let id = word(&ctl, 4);
            if word(&ctl, 5) != c.tag
                || word(&ctl, 7) != self.principal
                || word(&ctl, 8) != u64::from(op)
                || word(&ctl, 9) != body.len() as u64
                || word(&ctl, 10) != partition
                || &ctl[96..96 + body.len()] != body
            {
                ch.abort(port.0, id, 2)?;
                return Err(DENIED);
            }
            let parked = match ch.park(h, port.0, id) {
                Ok(p) => p,
                Err(e) => {
                    ch.abort(port.0, id, 2)?;
                    return Err(e);
                }
            };
            Ok(Flight {
                owner: self.principal,
                source: c.source,
                lease: lease.take(),
                slot: Some(parked),
            })
        })();
        if result.is_ok() {
            self.outstanding = true;
        } else {
            lease.take().ok_or(STALE)?.finish(&mut self.issuer)?
        }
        result
    }

    pub fn finish(
        &mut self,
        c: &Client,
        port: Port<'_>,
        f: &mut Flight,
        a: Answer,
    ) -> Result<Answer> {
        if f.owner != self.principal
            || f.source != c.source
            || c.oid != port.oid()?
            || a.len > 64
            || (a.business != 0 && (a.value != 0 || a.len != 0))
        {
            return Err(DENIED);
        }
        let (Destination::Local(t), Issued::Local(g)) = (&mut self.target, c.grant) else {
            return Err(DENIED);
        };
        t.validate(&self.issuer, g)?;
        let id = f.slot.as_ref().ok_or(STALE)?.id();
        let mut ch = Parked::resume(
            &mut f.slot,
            t.local_sender(f.lease.as_ref().ok_or(STALE)?)?,
            &mut self.replies,
            port.0,
        )?;
        a.publish(&mut ch, port.0, id)?;
        self.outstanding = false;
        f.lease.take().ok_or(STALE)?.finish(&mut self.issuer)?;
        let cq = ch.completion(0).ok_or(STALE)?;
        if word(cq, 0) != 1 || word(cq, 1) != 0 || word(cq, 4) != 1 || word(cq, 6) != 1 {
            return Err(STALE);
        }
        let out = Answer {
            business: word(cq, 2),
            value: word(cq, 3),
            len: word(cq, 5) as usize,
            body: cq[64..].try_into().unwrap(),
        };
        ch.ack(1, 1)?;
        Ok(out)
    }
    pub fn abandon(&mut self, f: &mut Flight) -> Result<()> {
        if self.principal != f.owner {
            return Err(DENIED);
        }
        let Destination::Local(t) = &mut self.target else {
            return Err(DENIED);
        };
        Parked::retire(&mut f.slot, t.local_sender(f.lease.as_ref().ok_or(STALE)?)?)?;
        self.outstanding = false;
        f.lease.take().ok_or(STALE)?.finish(&mut self.issuer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_grant_drains_on_disconnection() {
        assert!(core::mem::size_of::<Flight>() <= 416);
        for cut in 0..3 {
            let mut issuer = Space::new(1);
            let t = Target::create(1).unwrap();
            issuer.install(1, t.id(), 4, CREATE, false).unwrap();
            let mut p = Proxy {
                target: Destination::Local(t),
                issuer,
                owner: 11,
                principal: 12,
                notify: 13,
                replies: 0,
                imports: 0,
                crossed: 0,
                outstanding: false,
            };
            let service = FilePort::open().unwrap();
            let c = p
                .install(service.receiver(), 17, Route::FileSystem)
                .unwrap();
            let mut f = p.begin(&c, service.receiver(), 11, 1, b"test").unwrap();
            assert!(matches!(
                p.begin(&c, service.receiver(), 11, 1, b"b"),
                Err(BUSY)
            ));
            match cut {
                0 => {
                    let ticket = p.issuer.revoke(12, c.source).unwrap();
                    assert_eq!(p.issuer.progress(12, ticket), Err(crate::cspace::AGAIN));
                    assert!(
                        p.finish(&c, service.receiver(), &mut f, Answer::value(11))
                            .is_err()
                    );
                    p.abandon(&mut f).unwrap();
                    p.issuer.progress(12, ticket).unwrap();
                    p.issuer.finish(12, ticket).unwrap();
                }
                1 => {
                    service.close().unwrap();
                    let other = FilePort::open().unwrap();
                    assert!(
                        p.finish(&c, other.receiver(), &mut f, Answer::value(11))
                            .is_err()
                    );
                    p.abandon(&mut f).unwrap();
                    p.revoke(c).unwrap();
                }
                _ => {
                    assert_eq!(
                        p.finish(&c, service.receiver(), &mut f, Answer::value(11))
                            .unwrap()
                            .value,
                        11
                    );
                    assert!(
                        p.finish(&c, service.receiver(), &mut f, Answer::value(11))
                            .is_err()
                    );
                    p.revoke(c).unwrap();
                }
            }
            assert!(p.abandon(&mut f).is_err());
            assert!(!p.outstanding);
        }
    }
}

#[cfg(test)]
mod measure {
    extern crate std;

    use super::*;
    use core::hint::black_box;
    use std::time::Instant;

    struct Local(FilePort);
    impl Service for Local {
        fn port(&mut self, route: Route) -> Result<Port<'_>> {
            if route != Route::FileSystem {
                return Err(DENIED);
            }
            Ok(self.0.receiver())
        }
        fn process(&mut self, owner: u64, tag: u64, op: u32, payload: &[u8]) -> Result<Answer> {
            if (owner, tag, op, payload.len()) != (11, 17, 1, 28) {
                return Err(DENIED);
            }
            Ok(Answer::value(payload[0] as u64))
        }
    }

    #[test]
    #[ignore = "host microbenchmark only, run in release"]
    fn local_flight_cost() {
        let mut issuer = Space::new(1);
        let t = Target::create(1).unwrap();
        issuer.install(1, t.id(), 4, CREATE, false).unwrap();
        let mut p = Proxy {
            target: Destination::Local(t),
            issuer,
            owner: 11,
            principal: 12,
            notify: 13,
            replies: 0,
            imports: 0,
            crossed: 0,
            outstanding: false,
        };
        let mut service = Local(FilePort::open().unwrap());
        let c = p
            .install(service.0.receiver(), 17, Route::FileSystem)
            .unwrap();
        std::println!(
            "parked={} flight={} proxy={} native={}",
            core::mem::size_of::<Parked<32>>(),
            core::mem::size_of::<Flight>(),
            core::mem::size_of::<Proxy>(),
            core::mem::size_of::<Native>()
        );
        let mut samples = [[0u64; 101]; 2];
        for batch in 0..=101 {
            for j in 0..2 {
                let mode = (batch + j) % 2;
                let start = Instant::now();
                for i in 0..1000 {
                    let b = black_box([i as u8; 28]);
                    let value = if mode == 0 {
                        p.transact(&c, &mut service, 11, 1, &b).unwrap()
                    } else {
                        let mut f = p.begin(&c, service.0.receiver(), 11, 1, &b).unwrap();
                        let a = service.process(11, 17, 1, &b).unwrap();
                        p.finish(&c, service.0.receiver(), black_box(&mut f), a)
                            .unwrap()
                    };
                    assert_eq!(black_box(value.value), i as u8 as u64)
                }
                if batch != 0 {
                    samples[mode][batch - 1] = start.elapsed().as_nanos() as u64 / 1000
                }
            }
        }
        for (name, mut series) in ["synchronous", "parked"].into_iter().zip(samples) {
            series.sort_unstable();
            std::println!(
                "{name} ns/op median={} p99_batch={}",
                series[50],
                series[99]
            );
        }
        p.revoke(c).unwrap();
    }
}
