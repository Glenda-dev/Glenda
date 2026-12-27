use super::*;
use crate::{cspace::NO_RESOURCE, ipc::Wait};

#[derive(Default)]
struct Hal {
    token: u64,
    cpu: u64,
    enabled: bool,
    asserted: bool,
    eois: u64,
    delay: bool,
    fail: bool,
    deny: bool,
    masks: u64,
}
impl Hardware for Hal {
    fn online(&self, cpu: u64) -> bool {
        cpu < 2
    }
    fn bind(&mut self, id: u64, cpu: u64, trigger: u64, b: u64) -> Result<()> {
        assert_eq!(self.token, 0);
        assert_eq!(id, 55);
        assert!(matches!(trigger, 0 | 2 | 4));
        if self.deny {
            return Err(UNSUPPORTED);
        }
        self.cpu = cpu;
        self.token = b;
        Ok(())
    }
    fn enable(&mut self, _: u64, b: u64) -> Result<bool> {
        assert_eq!(self.token, b);
        assert!(!self.enabled);
        self.enabled = true;
        Ok(self.asserted)
    }
    fn mask(&mut self, _: u64, b: u64) -> Result<()> {
        assert_eq!(self.token, b);
        self.masks += 1;
        self.enabled = false;
        Ok(())
    }
    fn eoi(&mut self, _: u64, b: u64) -> Result<()> {
        assert!(!self.enabled);
        assert_eq!(b, self.token);
        self.eois += 1;
        Ok(())
    }
    fn drain(&mut self, _: u64, b: u64) -> Result<()> {
        assert_eq!(self.token, b);
        assert!(!self.enabled);
        if self.delay {
            return Err(AGAIN);
        }
        if self.fail {
            return Err(UNSUPPORTED);
        }
        Ok(())
    }
    fn route(&mut self, _: u64, old: u64, new: u64, cpu: u64) -> Result<()> {
        assert_eq!(old, self.token);
        assert_ne!(new, old);
        assert!(!self.enabled && !self.delay);
        self.token = new;
        self.cpu = cpu;
        Ok(())
    }
    fn unbind(&mut self, _: u64, b: u64) -> Result<()> {
        assert_eq!(self.token, b);
        assert!(!self.enabled && !self.delay);
        self.token = 0;
        Ok(())
    }
}

struct Fixture {
    s: Space<8>,
    n: Notification<2>,
    src: Source,
    hw: Hal,
}
fn request(handle: u64, method: u64, args: [u64; 4]) -> Request {
    Request {
        number: INVOKE,
        handle,
        method,
        args,
    }
}
impl Fixture {
    fn new() -> Self {
        let mut s = Space::new(1);
        s.install(1, 101, 4, IRQ | 8 | 1, false).unwrap();
        s.install(2, 202, 7, SIGNAL | 8192 | 8, false).unwrap();
        s.install(3, 101, 4, 16 | 1, false).unwrap();
        s.install(4, 104, 4, IRQ, false).unwrap();
        s.install(5, 202, 7, 8192, false).unwrap();
        Self {
            s,
            n: Notification::new(202),
            src: Source::new(101, 55, 1, 5).unwrap(),
            hw: Hal::default(),
        }
    }
    fn invoke(&mut self, r: Request) -> Reply {
        self.src
            .invoke(&mut self.s, 17, r, &mut self.n, 8, &mut self.hw)
    }
    fn call(&mut self, op: u64, b: u64, arg1: u64, arg2: u64) -> Reply {
        self.invoke(request(1, op, [b, arg1, arg2, 0]))
    }
    fn bind(&mut self) -> u64 {
        let r = self.invoke(request(1, 0x420, [2, 8, 0, 2]));
        assert_eq!(r, Reply(0, self.hw.token, 0));
        assert_ne!(r.1, 0);
        r.1
    }
    fn enable(&mut self) -> u64 {
        let b = self.bind();
        assert_eq!(self.call(0x421, b, 0, 0), Reply(0, 0, 0));
        b
    }
    fn event(&mut self, b: u64) -> Result<()> {
        self.src.interrupt(&self.s, &mut self.n, b, &mut self.hw)
    }
    fn progress(&mut self) -> Result<()> {
        self.src.progress(&mut self.s, &mut self.hw)
    }
    fn drain(&mut self, op: u64, b: u64, cpu: u64) -> u64 {
        let r = self.call(op, b, cpu, 0);
        assert_eq!(r, Reply(-16, r.1, 0));
        assert_ne!(r.1, 0);
        r.1
    }
}

#[test]
fn grant_and_wire_validation_precede_hardware() {
    let mut f = Fixture::new();
    for (h, args, error) in [
        (2, [2, 8, 0, 2], WRONG_TYPE),
        (3, [2, 8, 0, 2], DENIED),
        (4, [2, 8, 0, 2], DENIED),
        (1, [1, 8, 0, 2], WRONG_TYPE),
        (1, [5, 8, 0, 2], DENIED),
        (1, [2, 16, 0, 2], DENIED),
        (1, [2, 0, 0, 2], INVALID),
        (1, [2, 8, 0, 3], UNSUPPORTED),
        (1, [2, 8, 0, 5], INVALID),
        (1, [2, 8, 2, 2], UNSUPPORTED),
    ] {
        assert_eq!(f.invoke(request(h, 0x420, args)), Reply::error(error));
    }
    assert_eq!(f.call(0x427, 0, 0, 0), Reply::error(NO_METHOD));
    assert_eq!(f.call(0x1_0000_0420, 2, 8, 0), Reply::error(INVALID));
    assert_eq!(f.hw.token, 0);
    f.hw.deny = true;
    for _ in 0..12 {
        assert_eq!(f.call(0x420, 2, 8, 0), Reply::error(UNSUPPORTED));
    }
    f.hw.deny = false;
    let b = f.bind();
    assert_eq!(f.call(0x420, 2, 8, 0), Reply::error(BUSY));
    assert_eq!(f.call(0x426, b, 0, 0), Reply(0, 0, 1));
    assert_eq!(f.call(0x422, b, 0, 2), Reply::error(INVALID));
    assert_eq!(f.call(0x423, b, 1, 0), Reply::error(INVALID));
    assert_eq!(f.call(0x424, b, 9, 0), Reply::error(UNSUPPORTED));
    assert_eq!(f.hw.masks, 0);
}
#[test]
fn level_ack_rechecks_and_wakes_registered_waiter() {
    let mut f = Fixture::new();
    let b = f.enable();
    let Wait::Sleeping(w) = f.n.wait(&f.s, 2, 1, 8, 100, 0).unwrap() else {
        panic!()
    };
    f.event(b).unwrap();
    assert_eq!(f.n.resume(w, 0, false), Ok(Reply(0, 8, 2)));
    assert_eq!(f.call(0x426, b, 0, 0), Reply(0, 1, 3));
    assert_eq!(f.call(0x421, b, 1, 0), Reply::error(BUSY));
    assert_eq!(f.call(0x422, b, 0, 1), Reply::error(STALE));
    f.hw.asserted = true;
    assert_eq!(f.call(0x422, b, 1, 1), Reply(0, 2, 1));
    assert_eq!(f.hw.eois, 2);
    assert_eq!(f.n.peek(&f.s, 2), Ok(Reply(0, 8, 3)));
    assert_eq!(f.call(0x422, b, 1, 0), Reply::error(STALE));
    assert_eq!(f.call(0x422, b, 2, 0), Reply(0, 2, 0));
    assert_eq!(f.call(0x422, b, 2, 0), Reply::error(STALE));
    assert_eq!(f.call(0x426, b, 0, 0), Reply(0, 2, 1));
}
#[test]
fn coalesced_edges_and_messages_survive_mask_and_rebind() {
    for (class, bitmap, trigger) in [(1, 1, 0), (2, 16, 4)] {
        let mut f = Fixture::new();
        f.src = Source::new(101, 55, class, bitmap).unwrap();
        let Reply(0, b, 0) = f.invoke(request(1, 0x420, [2, 8, 0, trigger])) else {
            panic!()
        };
        assert_eq!(f.call(0x421, b, 0, 0), Reply(0, 0, 0));
        f.event(b).unwrap();
        let t = f.drain(0x423, b, 0);
        f.event(b).unwrap();
        f.event(b).unwrap();
        f.progress().unwrap();
        assert_eq!(f.s.finish_reply(17, t), Ok(Reply(0, 1, 1)));
        assert_eq!(f.call(0x422, b, 1, 0), Reply(0, 1, 0));
        assert_eq!(f.call(0x421, b, 1, 0), Reply(0, 2, 0));
        assert_eq!(f.call(0x426, b, 0, 0), Reply(0, 2, 3));
        assert_eq!(f.hw.eois, 3);
    }
}
#[test]
fn drain_ticket_owner_late_irq_and_one_shot_finish() {
    let mut f = Fixture::new();
    let b = f.enable();
    f.event(b).unwrap();
    let t = f.drain(0x424, b, 1);
    f.hw.delay = true;
    assert_eq!(f.progress(), Err(AGAIN));
    assert_eq!(f.s.finish_reply(17, t), Err(AGAIN));
    assert_eq!(f.s.progress_reply(18, t), Err(STALE));
    assert_eq!(f.call(0x425, b, 0, 0), Reply::error(BUSY));
    let mut foreign = Fixture::new();
    foreign.enable();
    assert_eq!(f.src.progress(&mut foreign.s, &mut f.hw), Err(STALE));
    f.hw.delay = false;
    f.progress().unwrap();
    let new = f.hw.token;
    assert_eq!(f.hw.cpu, 1);
    assert_eq!(f.s.progress_reply(17, t), Ok(Reply(0, 1, 0)));
    assert_eq!(f.s.finish_reply(18, t), Err(STALE));
    assert_eq!(f.s.finish_reply(17, t), Ok(Reply(0, new, 1)));
    assert_eq!(f.s.finish_reply(17, t), Err(STALE));
    assert_eq!(f.call(0x426, b, 0, 0), Reply::error(STALE));
    assert_eq!(f.event(b), Err(STALE));
    assert_eq!(f.hw.eois, 1);
    assert_eq!(f.call(0x426, new, 0, 0), Reply(0, 1, 3));
    let t = f.drain(0x425, new, 0);
    f.progress().unwrap();
    assert_eq!(f.s.finish_reply(17, t), Ok(Reply(0, 0, 0)));
    let next = f.bind();
    assert_ne!(next, new);
    assert_eq!(f.event(new), Err(STALE));
}
#[test]
fn revoke_either_grant_pins_hardware_until_confirmed() {
    for h in [1, 2] {
        let mut f = Fixture::new();
        let b = f.enable();
        let t = f.s.revoke(17, h).unwrap();
        assert_eq!(f.event(b), Err(REVOKED));
        assert_eq!(f.n.peek(&f.s, 5), Ok(Reply(0, 0, 1)));
        f.hw.delay = true;
        assert_eq!(f.src.reap(&mut f.s, false, &mut f.hw), Err(AGAIN));
        assert_eq!(f.s.finish(17, t), Err(AGAIN));
        f.hw.delay = false;
        f.src.reap(&mut f.s, false, &mut f.hw).unwrap();
        assert_eq!(f.s.finish(17, t), Ok(()));
        assert_eq!(f.hw.token, 0);
    }
}
#[test]
fn restrict_notification_during_route_never_opens_destination() {
    let mut f = Fixture::new();
    let b = f.enable();
    let t = f.drain(0x424, b, 1);
    let r = f.s.restrict(17, 2, 8192).unwrap();
    assert_eq!(f.s.finish(17, r), Err(AGAIN));
    f.progress().unwrap();
    assert_eq!(f.hw.token, 0);
    assert_eq!(f.hw.cpu, 0);
    assert_eq!(f.s.progress_reply(17, t), Ok(Reply(0, 3, REVOKED as u64)));
    assert_eq!(f.s.finish_reply(17, t), Ok(Reply::error(REVOKED)));
    assert_eq!(f.s.finish(17, r), Ok(()));
}
#[test]
fn exhausted_ticket_storage_does_not_mask() {
    let mut f = Fixture::new();
    let b = f.enable();
    for _ in 0..8 {
        f.s.reserve_drain(17, 7).unwrap();
    }
    assert_eq!(f.call(0x423, b, 0, 0), Reply::error(NO_RESOURCE));
    assert_eq!(f.hw.masks, 0);
    assert!(f.hw.enabled);
}
#[test]
fn failure_remains_quarantined_after_consumption() {
    let mut f = Fixture::new();
    let b = f.enable();
    let t = f.drain(0x425, b, 0);
    f.hw.fail = true;
    f.progress().unwrap();
    assert_eq!(
        f.s.progress_reply(17, t),
        Ok(Reply(0, 2, QUARANTINED as u64))
    );
    assert_eq!(f.s.finish_reply(17, t), Ok(Reply::error(QUARANTINED)));
    assert_eq!(f.call(0x421, b, 0, 0), Reply::error(QUARANTINED));
    let rev = f.s.revoke(17, 2).unwrap();
    assert_eq!(f.s.finish(17, rev), Err(AGAIN));
}
#[test]
fn removal_and_saturation_never_reuse_before_drain() {
    let mut f = Fixture::new();
    let b = f.enable();
    f.src.binding.as_mut().unwrap().seq = u64::MAX - 1;
    f.event(b).unwrap();
    assert_eq!(f.call(0x426, b, 0, 0), Reply(0, u64::MAX, 11));
    assert_eq!(f.call(0x422, b, u64::MAX, 1), Reply::error(EXHAUSTED));
    f.hw.delay = true;
    assert_eq!(f.src.reap(&mut f.s, true, &mut f.hw), Err(AGAIN));
    assert_eq!(f.call(0x426, b, 0, 0), Reply(0, u64::MAX, 15));
    f.hw.delay = false;
    f.src.reap(&mut f.s, true, &mut f.hw).unwrap();
    assert_eq!(f.call(0x420, 2, 8, 0), Reply::error(QUARANTINED));
}
