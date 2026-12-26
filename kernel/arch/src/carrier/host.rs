//! Fixed boot reservation. No service-provided address, image or identity
//! can extend this set. Only the boot CPU is online while it is in use.
use super::*;
use crate::paging::{PAGE, Tables};
use core::num::NonZeroU64;
use glenda_core::{
    boot::{BootInfo, Memory},
    carrier::{Binding, Entry, Host, Identity, Instance},
    cspace::{AGAIN, BUSY, NO_RESOURCE, STALE, Space, View},
    invoke::{DENIED, RANGE},
};

type Result<T> = core::result::Result<T, i64>;
const RW: u64 = 1 | 16 | 32 | 64 | 256;
pub(crate) const STACK_BYTES: u64 = 64 << 10;
pub(super) const BINDINGS: u64 = 16;
const BASE: u64 = crate::platform::BASE + 0x4000_0000;
const STRIDE: u64 = 8 << 20;
const GRANTS: [(u16, u64); 5] = [
    (5, 1 | 8 | 16 | 16384 | 32768),
    (4, 1 | 512 | 32768),
    (7, 1 | 4096 | 8192 | 32768),
    (2, RW),
    (2, RW),
];

pub(super) struct Reservation {
    pub boot: &'static BootInfo<'static>,
    pub pool: Memory,
    pub old_root: u64,
    pub old_low: u64,
    pub ram: u64,
    pub bytes: u64,
    pub handles: [u64; 5],
    pub views: [View; 5],
    pins: [u64; 5],
    source: u64,
    pub id: Identity,
    pub cpu: u64,
    pub tx: u64,
    pub rx: u64,
    pub tls: u64,
    pub stack: u64,
    pub ticket: Option<u64>,
}

impl Reservation {
    pub fn new(
        boot: &'static BootInfo<'static>,
        pool: Memory,
        low: u64,
        ram: (u64, u64, u64),
        ordinal: u64,
    ) -> Result<Self> {
        let cpu = boot
            .cpus()
            .find(|c| c.hwid == boot.boot_cpu())
            .ok_or(DENIED)?
            .index as u64;
        if ordinal >= BINDINGS || boot.window_bytes() > 1 << 20 || boot.page() != PAGE {
            return Err(NO_RESOURCE);
        }
        let bytes = STACK_BYTES + PAGE + 2 * boot.window_bytes();
        let start = ordinal.checked_mul(bytes).ok_or(RANGE)?;
        if start + bytes > ram.2 {
            return Err(NO_RESOURCE);
        }
        let pa = ram.1.checked_add(start).ok_or(RANGE)?;
        let end = machine::DIRECT
            .checked_add(pa)
            .and_then(|a| a.checked_add(bytes))
            .ok_or(RANGE)?;
        if end > boot.image_va() || pa % PAGE != 0 {
            return Err(RANGE);
        }
        let base = BASE + ordinal * STRIDE;
        if boot
            .memory()
            .any(|r| r.va != 0 && r.va < base + STRIDE && r.va + r.bytes > base)
        {
            return Err(BUSY);
        }
        let mut s = INITIAL.lock();
        let original = s.lookup(ram.0)?;
        if original.ty != 1
            || original.oid != ram.0
            || !boot
                .grants()
                .any(|g| g.ty == 1 && g.kind == 1 && g.base == ram.1 && g.bytes == ram.2)
        {
            return Err(DENIED);
        }
        let source = s.admit(ram.0, 0x210)?;
        let mut handles = [0; 5];
        let mut views = [original; 5];
        let mut pins = [0; 5];
        let principal = 0x4000 + ordinal;
        // These object IDs and H ranges belong only to the boot reservation.
        // No public Retype path is added for Notification, Thread or CSpace.
        for (i, (ty, rights)) in GRANTS.into_iter().enumerate() {
            let oid = 0x4000_0000 + ordinal * 16 + i as u64;
            let result = (|| {
                let mut slot = None;
                for j in 0..256 {
                    let h = ((ordinal + 16) << 8) + j;
                    match s.install(h, oid, ty, rights, false) {
                        Ok(()) => {
                            slot = Some(h);
                            break;
                        }
                        Err(BUSY | STALE) => continue,
                        Err(e) => return Err(e),
                    }
                }
                let h = slot.ok_or(NO_RESOURCE)?;
                handles[i] = h;
                views[i] = s.lookup(h)?;
                pins[i] = s.admit(h, rights)?;
                Ok(())
            })();
            if let Err(e) = result {
                for (&h, &pin) in handles.iter().zip(&pins) {
                    if pin != 0 {
                        s.complete(pin)?;
                    }
                    if h != 0 {
                        s.close(h)?;
                    }
                }
                s.complete(source)?;
                return Err(e);
            }
        }
        drop(s);
        let id = Identity {
            principal,
            partition: 1,
            thread_h: 1,
            space_h: 2,
            notify_h: 3,
            invoke_va: glenda_invoke as *const () as u64,
        };
        Ok(Self {
            boot,
            pool,
            old_root: machine::root(),
            old_low: low,
            ram: pa,
            bytes,
            handles,
            views,
            pins,
            source,
            id,
            cpu,
            tx: base,
            rx: base + (2 << 20),
            tls: base + (4 << 20),
            stack: base + (6 << 20),
            ticket: None,
        })
    }

    pub fn config(&self) -> [u8; 1024] {
        let mut out = [0; 1024];
        let [_, space, notify, data, stack] = self.handles;
        let offset = glenda_native_start as *const () as u64 - self.boot.image_va();
        let words = [
            0x1_31434947,
            0x0001_00a0_0000_040a,
            0,
            0,
            space,
            notify,
            self.tx,
            self.rx,
            0,
            0,
            offset,
            data,
            self.tls,
            self.tls,
            stack,
            self.stack,
            self.cpu,
        ];
        for (slot, value) in out.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            *slot = value.to_le_bytes();
        }
        out
    }

    pub fn wipe(&self) {
        require(machine::root() == self.old_root && !ACTIVE.load(Ordering::Acquire));
        // SAFETY: The source grant remains leased, the temporary root has
        // retired, and only the boot CPU owns the page-table and RAM extents.
        unsafe {
            core::ptr::write_bytes(
                (machine::DIRECT + self.ram) as *mut u8,
                0,
                self.bytes as usize,
            );
            core::ptr::write_bytes(self.pool.va as *mut u8, 0, self.pool.bytes as usize);
        }
    }

    pub fn release(self) -> Result<()> {
        // Verify every word before relinquishing any of the source leases.
        for (base, bytes) in [
            (machine::DIRECT + self.ram, self.bytes),
            (self.pool.va, self.pool.bytes),
        ] {
            if (0..bytes).step_by(8).any(|off| word(base, off) != 0) {
                return Err(BUSY);
            }
        }
        let mut s = INITIAL.lock();
        for (i, (&h, &pin)) in self.handles.iter().zip(&self.pins).enumerate() {
            s.complete(pin)?;
            if i == 0
                && let Some(ticket) = self.ticket
            {
                s.finish(1, ticket)?;
            } else {
                s.close(h)?;
            }
            if s.lookup(h).is_ok() {
                return Err(BUSY);
            }
        }
        s.complete(self.source)
    }
}

pub(super) struct Backend {
    pub r: Reservation,
    pub(super) reserve: Option<entry::Entry>,
    pub(super) image: Option<glenda_module::Image>,
    pub(super) peer_image: bool,
    pub(super) chain: bool,
    pub local: Option<Space<4>>,
    pub entry: Option<Entry>,
    pub roots: (u64, u64),
    ready: Option<Instance>,
    permitted: Option<Instance>,
    running: Option<Instance>,
    fenced: Option<Instance>,
    pub(super) blocked: Option<Instance>,
    stopped: bool,
    pub deadline: u64,
    pub authorized_at: u64,
    pub off_stack: bool,
}

impl Backend {
    pub fn new(r: Reservation, image: Option<glenda_module::Image>) -> Self {
        Self {
            r,
            reserve: None,
            image,
            peer_image: false,
            chain: false,
            local: None,
            entry: None,
            roots: (0, 0),
            ready: None,
            permitted: None,
            running: None,
            fenced: None,
            blocked: None,
            stopped: false,
            deadline: 0,
            authorized_at: 0,
            off_stack: true,
        }
    }

    // Signed LLGo entry includes first-use translation, tracing, and a
    // separate kernel Channel. The small exit/revoke/expiry probes retain
    // their own shorter ceilings. Neither changes the owner's CPU share.
    pub(super) fn unpermitted(&self, current: Instance) -> bool {
        self.ready == Some(current)
            && self.running.is_none()
            && self.permitted.is_none()
            && self.deadline == 0
            && self.fenced.is_none()
            && self.off_stack
    }
    pub fn image_active(&self) -> bool {
        self.image.is_some() || self.chain
    }
    pub fn allowance_ns(&self) -> u64 {
        if self.image_active() {
            64_000_000
        } else {
            16_000_000
        }
    }
    /// A one-shot limit nested inside the first subject's existing budget.
    /// Only the signed boot driver can issue this, never a service caller.
    pub fn authorize(&mut self, ready: Instance) -> Result<()> {
        self.authorize_at(ready, None)
    }
    pub(super) fn authorize_at(
        &mut self,
        ready: Instance,
        first: Option<admission::Stamp>,
    ) -> Result<()> {
        if self.reserve.is_some() {
            return Err(DENIED);
        }
        self.authorize_time(ready, first)
    }
    pub(super) fn authorize_reserve(&mut self, ready: Instance) -> Result<()> {
        if self.reserve.is_none() {
            return Err(DENIED);
        }
        self.authorize_time(ready, None)
    }
    fn authorize_time(&mut self, ready: Instance, first: Option<admission::Stamp>) -> Result<()> {
        if self.ready != Some(ready) || self.deadline != 0 {
            return Err(STALE);
        }
        let hz = self.r.boot.clock_hz();
        let wall = if self.image_active() {
            hz.checked_mul(2).ok_or(RANGE)?
        } else {
            hz.div_ceil(4)
        };
        // Start the wall charge at the admission sample, never at a later
        // retry or after switching page tables.
        let now = first.map_or_else(machine::ticks, |stamp| stamp.now);
        self.deadline = now.checked_add(wall).ok_or(RANGE)?;
        self.authorized_at = now;
        Ok(())
    }

    fn map(&self) -> Result<Tables> {
        let r = &self.r;
        let mut t = Tables::temporary(r.boot, r.pool).map_err(|_| NO_RESOURCE)?;
        #[cfg(target_arch = "x86_64")]
        for m in r
            .boot
            .memory()
            .filter(|m| m.kind == glenda_core::boot::MMIO && m.va == machine::APIC)
        {
            t.map(t.root, m.va, m.pa, m.bytes, m.flags, m.attr)
                .map_err(|_| NO_RESOURCE)?;
        }
        let len = r.boot.window_bytes();
        for (va, off, size, flags) in [
            (r.stack, 0, STACK_BYTES, 3),
            (r.tls, STACK_BYTES, PAGE, 3),
            (r.tx, STACK_BYTES + PAGE, len, 3),
            (r.rx, STACK_BYTES + PAGE + len, len, 1),
            (crate::platform::RX_WRITER, STACK_BYTES + PAGE + len, len, 3),
        ] {
            t.map(t.root, va, r.ram + off, size, flags, 0)
                .map_err(|_| NO_RESOURCE)?;
        }
        if self.chain {
            crate::leaf::chain::map(&mut t, self.peer_image).map_err(|_| DENIED)?;
        } else if let Some(image) = &self.image {
            crate::leaf::map_receive(&mut t, image, self.peer_image).map_err(|_| DENIED)?;
        }
        // The peer's reply record remains on its stopped stack. Walk
        // every other reservation, including both service windows, before
        // granting execution. An absent parent page skips its whole gap.
        for ordinal in 0..BINDINGS {
            let mut va = BASE + ordinal * STRIDE;
            if va == r.tx {
                continue;
            }
            let end = va + STRIDE;
            while va < end {
                let (pte, next) = t.lookup(t.root, va).map_err(|_| RANGE)?;
                if pte != 0 || next <= va {
                    return Err(BUSY);
                }
                va = next;
            }
        }
        for guard in [r.stack - PAGE, r.stack + STACK_BYTES] {
            if t.lookup(t.root, guard).map_err(|_| RANGE)?.0 != 0 {
                return Err(BUSY);
            }
        }
        Ok(t)
    }
}

impl Host for Backend {
    fn ram(&self, v: View) -> Result<u64> {
        if v == self.r.views[3] {
            Ok(PAGE)
        } else if v == self.r.views[4] {
            Ok(STACK_BYTES)
        } else {
            Err(DENIED)
        }
    }
    fn identity(&self, b: &Binding) -> Result<Identity> {
        let r = &self.r;
        let data = b.data.ok_or(DENIED)?;
        if self.entry.is_some()
            || b.thread != r.views[0]
            || b.space != r.views[1]
            || b.notify != r.views[2]
            || b.code.is_some()
            || b.pc != glenda_native_start as *const () as u64
            || b.cpu != r.cpu
            || data.source != Some(r.views[3])
            || data.base != r.tls
            || b.tls != r.tls
            || b.stack.source != Some(r.views[4])
            || b.stack.base != r.stack
            || b.tx.base != r.tx
            || b.rx.base != r.rx
        {
            return Err(DENIED);
        }
        Ok(r.id)
    }
    fn bind(&mut self, b: &Binding, id: Identity) -> Result<()> {
        let r = &self.r;
        let mut local = Space::new(id.partition);
        for (h, oid, ty, rights) in b.grants(id) {
            local.install(h, oid, ty, rights, true)?;
        }
        r.wipe();
        let prepared: Result<(Tables, Entry)> = (|| {
            let tables = self.map()?;
            let len = r.boot.window_bytes();
            // SAFETY: A bounded private RAM extent. Initialization is complete
            // before installing the supervisor root. No reference crosses launch.
            let entry = unsafe {
                let base = machine::DIRECT + r.ram + STACK_BYTES;
                (base as *mut u64).write(id.principal);
                let rx =
                    core::slice::from_raw_parts_mut((base + PAGE + len) as *mut u8, len as usize);
                b.initialize(r.boot, id, rx)?
            };
            Ok((tables, entry))
        })();
        let (tables, entry) = prepared.inspect_err(|_| r.wipe())?;
        self.local = Some(local);
        self.roots = (tables.root, tables.low);
        self.entry = Some(entry);
        Ok(())
    }
    fn window(&self, _: u64, _: Identity) -> Result<(u64, u64, [u64; 12])> {
        Err(AGAIN)
    }
    fn ready(&mut self, next: Instance) -> Result<()> {
        if self.ready.is_some()
            || self.entry.is_none()
            || next.cpu != self.r.cpu
            || next.oid != self.r.views[0].oid
        {
            return Err(DENIED);
        }
        if let Some(old) = self.blocked {
            if next
                != (Instance {
                    seq: old.seq.checked_add(1).ok_or(RANGE)?,
                    ..old
                })
            {
                return Err(STALE);
            }
            self.blocked = None;
        }
        self.ready = Some(next);
        Ok(())
    }
    fn permit(&mut self, current: Instance) -> Result<NonZeroU64> {
        if self.ready != Some(current) || self.permitted.is_some() || self.running.is_some() {
            return Err(STALE);
        }
        if self.deadline == 0 || machine::ticks() >= self.deadline {
            return Err(DENIED);
        }
        let ns = NonZeroU64::new(self.allowance_ns()).ok_or(RANGE)?;
        self.ready = None;
        self.permitted = Some(Instance {
            seq: current.seq + 1,
            ..current
        });
        Ok(ns)
    }
    fn activate(&mut self, current: Instance, initial: bool) -> Result<()> {
        if initial == self.stopped || self.permitted != Some(current) || self.fenced.is_some() {
            return Err(STALE);
        }
        {
            let s = INITIAL.lock();
            for (h, v) in self.r.handles.iter().zip(self.r.views) {
                if s.lookup(*h)? != v {
                    return Err(DENIED);
                }
            }
        }
        if machine::ticks() >= self.deadline {
            return Err(STALE);
        }
        self.stopped = false;
        self.permitted = None;
        self.running = Some(Instance {
            seq: current.seq + 1,
            ..current
        });
        Ok(())
    }
    fn fence(&mut self, old: Instance, exit: Option<u64>) {
        if self.blocked == Some(old) {
            require(
                exit.is_some()
                    && self.off_stack
                    && self.running.is_none()
                    && self.permitted.is_none()
                    && self.ready.is_none(),
            );
            self.blocked = None;
        } else {
            require(self.running == Some(old));
        }
        self.stopped = exit.is_none();
        self.running = None;
        self.fenced = Some(old);
    }
    fn quiesce(&mut self, old: Instance) -> Result<()> {
        if self.fenced != Some(old)
            || !self.off_stack
            || ACTIVE.load(Ordering::Acquire)
            || machine::root() != self.r.old_root
        {
            return Err(AGAIN);
        }
        if self.stopped {
            self.fenced = None;
        }
        self.deadline = 0;
        Ok(())
    }
    fn drain(&mut self, old: Instance) -> Result<()> {
        self.quiesce(old)?;
        if self.chain && !self.peer_image {
            if self.r.ticket.is_none() {
                return Err(DENIED);
            }
            crate::leaf::chain::retire(old, self.local.as_mut().ok_or(DENIED)?)?;
        }
        self.r.wipe();
        self.entry = None;
        self.image = None;
        self.local = None;
        self.roots = (0, 0);
        self.fenced = None;
        Ok(())
    }
}
