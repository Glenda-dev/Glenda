//! Signed VM1 policy. Only the pinned first thread can publish device
//! levels. It drives this serialized provider outside all guest entries.
use super::*;
use crate::ipc::{Notification, Wait};
const BELLS: u64 = 38;
const PRODUCER: u64 = 39;
const QUEUES: [(u64, u64); 4] = [
    (0x0a00_0050, 0),
    (0x0a01_0050, 0),
    (0x0a02_0050, 0),
    (0x0a02_0050, 1),
];
const LINES: [u64; 4] = [48, 49, 50, 64];
pub(super) struct Endpoints {
    bells: Notification<1>,
    tx: [u64; 4],
    rx: [u64; 4],
    levels: u64,
}
impl Endpoints {
    pub(super) fn install(
        s: &mut Space<40>,
        oid: u64,
        producer: Option<View>,
    ) -> Result<Self, i64> {
        if let Some(p) = producer {
            if p.oid != crate::invoke::SELF || p.ty != 5 || p.rights & (Q | BIND) != (Q | BIND) {
                return Err(DENIED);
            }
            s.install(PRODUCER, p.oid, 5, Q | BIND, true)?;
            s.install(BELLS, oid + BELLS, 7, 4096 | 8192, true)?;
        }
        Ok(Self {
            bells: Notification::new(oid + BELLS),
            tx: [0; 4],
            rx: [0; 4],
            levels: 0,
        })
    }
    pub(super) fn grant(
        &self,
        s: &Space<40>,
        caller: Caller,
        body: &[u64],
    ) -> Result<Option<Binding>, i64> {
        let [kind, _, h, mask, gpa, width, value, intid, 0, 0] = *body else {
            return Err(INVALID);
        };
        // Never authorize accelerators for GIC registers or the full
        // VirtIO MMIO aperture. Each bit has exactly one queue.
        match kind {
            1 if h == BELLS
                && width == 4
                && QUEUES
                    .iter()
                    .enumerate()
                    .any(|(i, q)| *q == (gpa, value) && mask == 1 << i) => {}
            2 if h == PRODUCER && LINES.contains(&intid) => {}
            _ => return Err(DENIED),
        }
        let v = s.lookup(h)?;
        Ok(Some(Binding {
            owner: caller,
            notify_oid: if kind == 1 { v.oid } else { 0 },
            mask,
            branch: v.branch,
        }))
    }
}
impl Domain {
    pub(super) fn install_links(&mut self, vm1: bool) -> Result<(), i64> {
        let vm = self.vm.oid;
        if vm1 {
            for (i, (gpa, value)) in QUEUES.into_iter().enumerate() {
                self.devices.tx[i] = self
                    .done(
                        0x326,
                        0,
                        [vm, 0, 0, 0],
                        &[1, vm, BELLS, 1 << i, gpa, 4, value, 0, 0, 0],
                        0,
                    )?
                    .0;
            }
        }
        for (i, intid) in LINES.into_iter().enumerate() {
            if vm1 == (i != 3) {
                self.devices.rx[i] = self
                    .done(
                        0x326,
                        0,
                        [vm, 0, 0, 0],
                        &[2, vm, PRODUCER, 0, 0, 0, 0, intid, 0, 0],
                        0,
                    )?
                    .0;
            }
        }
        Ok(())
    }
    pub fn post_bell(&mut self, run: Run, pc: u64, trap: Trap, ready: u64) -> Result<bool, i64> {
        let Trap::Store {
            gpa,
            width: 4,
            value,
        } = trap
        else {
            return Ok(false);
        };
        if self.active.map(|x| x.0) != Some(run) {
            return Err(DENIED);
        }
        if !QUEUES
            .iter()
            .enumerate()
            .any(|(i, q)| *q == (gpa, value) && ready & (1 << i) != 0)
        {
            return Ok(false);
        }
        self.vm
            .doorbell(&self.space, &mut self.devices.bells, run, pc, trap)
    }
    pub fn take_bells(&mut self) -> Result<u64, i64> {
        if self.active.is_some() {
            return Err(BUSY);
        }
        let bell = &mut self.devices.bells;
        let r = bell.peek(&self.space, BELLS)?;
        if r.1 == 0 {
            return Ok(0);
        }
        match bell.wait(&self.space, BELLS, r.2, 15, 0, 0)? {
            Wait::Ready(result) if result.1 == r.1 => Ok(result.1),
            _ => Err(STALE),
        }
    }
    pub fn set_levels(&mut self, levels: u64) -> Result<u64, i64> {
        if self.active.is_some() || levels > 15 {
            return Err(DENIED);
        }
        let mut posted = 0;
        for (i, id) in self.devices.rx.into_iter().enumerate() {
            let bit = 1 << i;
            if (levels ^ self.devices.levels) & bit != 0 {
                if id == 0 {
                    return Err(DENIED);
                }
                self.done(
                    0x328,
                    0,
                    [self.vm.oid, id, self.vm.oid, (levels >> i) & 1],
                    &[],
                    0,
                )?;
                self.devices.levels ^= bit;
                posted += 1;
            }
        }
        Ok(posted)
    }
    pub fn retire_links(&mut self) -> Result<(u64, u64), i64> {
        if self.vm.state != State::Paused || self.take_bells()? != 0 || self.devices.levels != 0 {
            return Err(BUSY);
        }
        let mut drained = 0;
        let mut stale = 0;
        for (i, id) in self
            .devices
            .tx
            .into_iter()
            .chain(self.devices.rx)
            .enumerate()
        {
            if id == 0 {
                continue;
            }
            let args = [self.vm.oid, id, 0, 0];
            self.done(0x327, 0, args, &[], 0)?;
            drained += 1;
            let result = if i < 4 {
                self.done(0x327, 0, args, &[], 0)
            } else {
                self.done(0x328, 0, [self.vm.oid, id, self.vm.oid, 1], &[], 0)
            };
            if result != Err(STALE) {
                return Err(BUSY);
            }
            stale += 1;
        }
        self.devices.rx = [0; 4];
        self.devices.tx = [0; 4];
        Ok((drained, stale))
    }
}
