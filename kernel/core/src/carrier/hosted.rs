//! Single cooperative service, with mapping and alias ownership retained by
//! the boot allocator. No pointers to guest data or firmware are accepted.
use super::*;
use core::{
    num::NonZeroU64,
    sync::atomic::{AtomicU64, Ordering},
};

pub struct HostedConfig {
    pub code: [u64; 2],
    pub ro: [u64; 2],
    pub data: [u64; 2],
    pub stack: [u64; 2],
    pub tx: u64,
    pub rx: u64,
    pub tls: u64,
    pub entry: u64,
    pub invoke_va: u64,
}

struct Backend {
    frames: [(View, u64); 4],
    id: Identity,
    binding: Option<Binding>,
    local: Space<32>,
    queued: Option<Instance>,
    active: Option<Instance>,
    fenced: Option<Instance>,
    budget: NonZeroU64,
}

impl Host for Backend {
    fn ram(&self, v: View) -> Result<u64> {
        self.frames
            .iter()
            .find_map(|&(view, len)| (view == v).then_some(len))
            .ok_or(DENIED)
    }
    fn identity(&self, _: &Binding) -> Result<Identity> {
        Ok(self.id)
    }
    fn bind(&mut self, b: &Binding, id: Identity) -> Result<()> {
        if self.binding.is_some() || b.ro.is_none() {
            return Err(DENIED);
        }
        let mut local = Space::new(id.partition);
        for (h, oid, ty, rights) in b.grants(id) {
            local.install(h, oid, ty, rights, true)?;
        }
        self.local = local;
        self.binding = Some(b.clone());
        Ok(())
    }
    fn window(&self, _: u64, _: Identity) -> Result<(u64, u64, [u64; 12])> {
        Err(AGAIN)
    }
    fn ready(&mut self, next: Instance) -> Result<()> {
        if self.binding.is_none()
            || self.active.is_some()
            || self.queued.is_some()
            || self.fenced.is_some()
        {
            return Err(BUSY);
        }
        self.queued = Some(next);
        Ok(())
    }
    fn permit(&mut self, i: Instance) -> Result<NonZeroU64> {
        if self.queued != Some(i) {
            return Err(STALE);
        }
        self.queued = None;
        self.active = Some(Instance {
            seq: i.seq + 1,
            ..i
        });
        Ok(self.budget)
    }
    fn activate(&mut self, i: Instance, _: bool) -> Result<()> {
        if self.active != Some(i) {
            return Err(STALE);
        }
        self.active = Some(Instance {
            seq: i.seq + 1,
            ..i
        });
        Ok(())
    }
    fn fence(&mut self, i: Instance, _: Option<u64>) {
        self.fenced = Some(i);
    }
    fn quiesce(&mut self, i: Instance) -> Result<()> {
        if self.fenced != Some(i) || self.active.is_some_and(|v| v != i) {
            return Err(STALE);
        }
        self.active = None;
        self.queued = None;
        self.fenced = None;
        Ok(())
    }
    fn drain(&mut self, _: Instance) -> Result<()> {
        self.local = Space::new(1);
        self.binding = None;
        Ok(())
    }
}

fn first(space: &Space<256>) -> Caller<'_, 256> {
    Caller {
        space,
        space_oid: SPACE,
        principal: 1,
        first_root: true,
    }
}

#[must_use = "retire on the host stack before returning the mapping lease"]
pub struct Hosted {
    thread: Carrier,
    backend: Backend,
    entry: Entry,
    handles: [(u64, View); 7],
    instance: u64,
    ram: Option<(u64, View, u64)>,
}

impl Hosted {
    /// The caller is the actual boot subject and owns pinned ordinary RAM
    /// for every segment. It prepares the approved mappings, seals all aliases
    /// and zeroes TX and stack before publication. Keep them until retirement.
    pub fn register(
        space: &mut Space<256>,
        boot: &BootInfo<'_>,
        cfg: &HostedConfig,
        physical: [u64; 3],
        rx: &mut [u8],
    ) -> Result<Self> {
        // The selected service image is one contiguous extent. The stack
        // and TX/RX pair are independent grants from the same RAM arena.
        let image = cfg.code[1]
            .checked_add(cfg.ro[1])
            .and_then(|n| n.checked_add(cfg.data[1]))
            .ok_or(RANGE)?;
        let sizes = [
            image,
            cfg.stack[1],
            boot.window_bytes().checked_mul(2).ok_or(RANGE)?,
        ];
        let mut ends = [0; 3];
        for i in 0..3 {
            if (physical[i] | sizes[i]) & (boot.page() - 1) != 0 || sizes[i] == 0 {
                return Err(RANGE);
            }
            ends[i] = physical[i].checked_add(sizes[i]).ok_or(RANGE)?;
            if (0..i).any(|j| physical[i] < ends[j] && physical[j] < ends[i]) {
                return Err(BUSY);
            }
        }
        let h = boot
            .grants()
            .enumerate()
            .find_map(|(i, g)| {
                if g.kind != 1 || g.aux[1] != 0 {
                    return None;
                }
                let end = g.base.checked_add(g.bytes)?;
                (0..3)
                    .all(|j| g.base <= physical[j] && ends[j] <= end)
                    .then_some(crate::invoke::FIRST_GRANT + i as u64)
            })
            .ok_or(DENIED)?;
        let view = require(space, h, 1, CTL | CREATE)?;
        if view.oid != h {
            return Err(DENIED);
        }
        let lease = space.admit(h, CTL | CREATE)?;
        match Self::create(
            space,
            &Layout::from_boot(boot),
            boot.first_budget(),
            cfg,
            rx,
        ) {
            Ok(mut service) => {
                service.ram = Some((h, view, lease));
                Ok(service)
            }
            Err(code) => {
                space.complete(lease)?;
                Err(code)
            }
        }
    }
    pub(super) fn create(
        space: &mut Space<256>,
        boot: &Layout<'_>,
        budget: u64,
        cfg: &HostedConfig,
        rx: &mut [u8],
    ) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1 << 45);
        let base = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(8))
            .map_err(|_| EXHAUSTED)?;
        let instance = space.ensure_instance()?;
        if rx.len() as u64 != boot.window_bytes || rx.len() < 384 {
            return Err(RANGE);
        }
        if [
            cfg.code[0],
            cfg.ro[0],
            cfg.data[0],
            cfg.stack[0],
            cfg.tx,
            cfg.rx,
        ]
        .into_iter()
        .any(|v| v < u64::MAX << (boot.va_bits - 1))
        {
            return Err(RANGE);
        }
        let mut handles = [(0, require(space, ADMIN, 4, CTL | BIND)?); 7];
        let result = (|| {
            for (i, (ty, rights)) in [
                (5, Q | CTL | BIND | RUN),
                (4, Q | CREATE | BIND | CTL),
                (7, Q | WAIT | SIGNAL | BIND | CTL),
                (2, RX),
                (2, CTL | 32 | 256),
                (2, RW),
                (2, RW),
            ]
            .into_iter()
            .enumerate()
            {
                let h = space.free_handle()?;
                space.install(h, base + i as u64, ty, rights, false)?;
                handles[i] = (h, space.lookup(h)?);
            }
            let [thread_h, s, n, ch, rh, dh, sh] = handles.map(|(h, _)| h);
            let lengths = [cfg.code[1], cfg.ro[1], cfg.data[1], cfg.stack[1]];
            let id = Identity {
                principal: base + 7,
                partition: 1,
                thread_h: 0x11,
                space_h: 0x12,
                notify_h: 0x13,
                invoke_va: cfg.invoke_va,
            };
            let mut backend = Backend {
                frames: core::array::from_fn(|i| (handles[i + 3].1, lengths[i])),
                id,
                binding: None,
                local: Space::new(1),
                queued: None,
                active: None,
                fenced: None,
                budget: NonZeroU64::new(budget).ok_or(RANGE)?,
            };
            let mut control = [0; 1024];
            output(
                &mut control,
                0x40a,
                &[
                    s,
                    n,
                    cfg.tx,
                    cfg.rx,
                    ch,
                    cfg.code[0],
                    cfg.entry.checked_sub(cfg.code[0]).ok_or(RANGE)?,
                    dh,
                    cfg.data[0],
                    cfg.tls,
                    sh,
                    cfg.stack[0],
                    0,
                    0,
                    0,
                    0,
                ],
            );
            let mut thread = Carrier::new(handles[0].1)?;
            let caller = first(space);
            let (_, seq) = thread.query(&caller, thread_h, 1, &mut [0; 1024])?;
            thread.register_checked(
                &caller,
                ADMIN,
                [thread_h, seq, rh, cfg.ro[0]],
                &control,
                boot,
                &mut backend,
            )?;
            let b = backend.binding.as_ref().ok_or(DENIED)?;
            rx.fill(0);
            let entry = b.initialize_header(boot, id, &mut rx[..384])?;
            Ok(Self {
                thread,
                backend,
                entry,
                handles,
                instance,
                ram: None,
            })
        })();
        if result.is_err() {
            for (h, _) in handles.into_iter().rev().filter(|(h, _)| *h != 0) {
                space.close(h)?;
            }
        }
        result
    }
    fn verify(&self, s: &Space<256>) -> Result<()> {
        if s.identity() != self.instance {
            return Err(DENIED);
        }
        if let Some((h, view, _)) = self.ram
            && s.lookup(h)? != view
        {
            return Err(DENIED);
        }
        for &(h, v) in &self.handles {
            if s.lookup(h)? != v {
                return Err(DENIED);
            }
        }
        Ok(())
    }
    /// Protected caller identity for the supervisor's parked module path.
    pub(super) fn module_identity(&self) -> Result<(u64,u64)> {
        if self.thread.state != State::Stopped || self.backend.active.is_some() {
            return Err(BUSY);
        }
        let id = self.backend.id;
        Ok((id.principal,id.notify_h))
    }
    pub fn space_mut(&mut self) -> &mut Space<32> {
        &mut self.backend.local
    }
    pub fn enter(&mut self, s: &Space<256>) -> Result<Entry> {
        self.verify(s)?;
        let seq = self.thread.instance().seq;
        self.thread
            .ready(&first(s), self.handles[0].0, seq, &mut self.backend)?;
        let permit = self
            .thread
            .permit(self.thread.instance(), &mut self.backend)?;
        self.thread.activate(permit, &mut self.backend)?;
        Ok(self.entry)
    }
    /// Only after returning to the pinned supervisor stack.
    pub fn leave(&mut self, s: &Space<256>) -> Result<()> {
        self.verify(s)?;
        let old = self.thread.stop(
            &first(s),
            self.handles[0].0,
            self.thread.instance().seq,
            &mut self.backend,
        )?;
        self.thread.progress(old, &mut self.backend)?;
        Ok(())
    }
    /// The caller must first withdraw mappings and drain all old callbacks.
    pub fn retire(&mut self, s: &mut Space<256>) -> Result<()> {
        self.verify(s)?;
        if self.thread.state != State::Stopped {
            return Err(BUSY);
        }
        let old = self.thread.revoke(&mut self.backend)?;
        self.thread.progress(old, &mut self.backend)?;
        for &(h, _) in self.handles.iter().rev() {
            s.close(h)?;
        }
        if let Some((_, _, lease)) = self.ram.take() {
            s.complete(lease)?;
        }
        Ok(())
    }
}

/// Frozen local names of one executing service. The dispatch adapter holds
/// an immutable borrow of Hosted across the synchronous call, so no branch
/// can be restricted, revoked or replaced during this snapshot.
pub struct HostedAccess {
    grants: [(u64, View); 3],
}

impl Hosted {
    pub fn access(&self) -> Result<HostedAccess> {
        if self.thread.state != State::Running
            || self.backend.active != Some(self.thread.instance())
        {
            return Err(DENIED);
        }
        let id = self.backend.id;
        let grant = |h| self.backend.local.lookup(h).map(|v| (h, v));
        Ok(HostedAccess {
            grants: [grant(id.thread_h)?, grant(id.space_h)?, grant(id.notify_h)?],
        })
    }
}

impl HostedAccess {
    pub fn invoke(
        &self,
        req: crate::invoke::Request,
        boot: &BootInfo<'_>,
        now: u64,
    ) -> crate::invoke::Reply {
        use crate::invoke::{BAD_HANDLE, INVOKE, NO_CALL, Reply, UNSUPPORTED};
        if req.number != INVOKE {
            return Reply::error(NO_CALL);
        }
        let Some(&(_, v)) = self.grants.iter().find(|(h, _)| *h == req.handle) else {
            return Reply::error(BAD_HANDLE);
        };
        if v.rights & Q == 0 {
            return Reply::error(DENIED);
        }
        if req.method >> 32 != 0 {
            return Reply::error(INVALID);
        }
        if req.method >> 8 != 0 && req.method >> 8 != u64::from(v.ty) {
            return Reply::error(WRONG_TYPE);
        }
        if matches!(req.method, 1 | 0x407 | 0x408 | 0x40c) && req.args != [0; 4] {
            return Reply::error(INVALID);
        }
        match req.method {
            1 => Reply(0, v.ty as u64, v.rights),
            0x407 => Reply(0, boot.now_ns(now), boot.clock_hz()),
            0x408 => Reply(0, boot.features(), boot.machine() as u64),
            0x40c => Reply::error(AGAIN),
            0x401..=0x406 | 0x40a | 0x40b | 0x40d => Reply::error(DENIED),
            _ => Reply::error(UNSUPPORTED),
        }
    }
}

impl Hosted {
    /// Capture only the effective receiver of an active, registered carrier.
    /// The grant and principal are rechecked on every settlement operation.
    pub(super) fn fault_receiver(&self, h: u64) -> Result<(u64, View)> {
        self.access()?;
        let endpoint = require(&self.backend.local, h, 6, (1 << 11) | BIND)?;
        if endpoint.tag != 0 {
            return Err(DENIED);
        }
        Ok((self.backend.id.principal, endpoint))
    }
}

/// One fixed-stack resident. The boot scheduler owns both the slot and
/// the registered carrier, and must keep mappings pinned through leave.
pub struct Resident {
    host: Hosted,
    slot: reserve::Slot,
}
impl Hosted {
    pub fn reserve(mut self,s:&Space<256>,boot:&BootInfo<'_>,now:u64,ns:u64)->Result<Resident>{
        self.verify(s)?;
        let thread=self.handles[0].0;
        let c=first(s);
        let cpu=self.thread.instance().cpu;
        let sched=boot.grants().enumerate().find_map(|(i,g)|
            (g.kind==6 && g.id==cpu).then_some(crate::invoke::FIRST_GRANT+i as u64)).ok_or(DENIED)?;
        self.thread.ready(&c,thread,self.thread.instance().seq,&mut self.backend)?;
        let period=boot.first_period();
        let mut slot=reserve::Slot::reserve(&c,ADMIN,&self.thread,[thread,cpu,ns,period],boot,now)?;
        slot.bind(&c,sched,boot,[thread,ns,period])?;
        Ok(Resident{host:self,slot})
    }
}
impl Resident {
    pub fn boundary(&self)->Result<u64>{self.slot.next()}
    pub fn enter(&mut self,s:&Space<256>,now:u64)->Result<(Entry,u64)>{
        self.enter_on(s, || now)
    }
    /// Acquire and validate while the scheduler still owns the CPU.
    /// The host holds its CSpace lock and an exclusive borrow of this
    /// carrier across the switch. The callback transfers calendar ownership
    /// exactly once and returns the counter *before* activation.
    pub fn enter_on(&mut self,s:&Space<256>,switch:impl FnOnce()->u64)->Result<(Entry,u64)>{
        let h=&mut self.host;
        h.verify(s)?;
        if h.thread.state==State::Stopped{
            h.thread.ready(&first(s),h.handles[0].0,h.thread.instance().seq,&mut h.backend)?;
        }
        self.slot.claim(&h.thread)?;
        let p=h.thread.permit(h.thread.instance(),&mut h.backend)?;
        let now=switch();
        let result=h.thread.activate(p,&mut h.backend)
            .and_then(|active|self.slot.open(active,now));
        match result {
            Ok(end)=>Ok((h.entry,end)),
            Err(e)=>{
                // No entry PC was handed out. Fence the permitted or
                // activated thread and clear the unstarted slot claim.
                h.leave(s)?;
                self.slot.settle()?;
                Err(e)
            }
        }
    }
    pub fn leave(&mut self,s:&Space<256>,now:u64)->Result<u64>{
        let elapsed=self.slot.close(now)?;
        self.host.leave(s)?;
        self.slot.settle()?;
        Ok(elapsed)
    }
    /// Stop publication before calling. The fallback is the first subject
    /// with its ordinary budget restored, not the retiring service itself.
    pub fn retire(mut self,s:&mut Space<256>,fallback:bool)->Result<()>{
        self.slot.unbind()?;
        let ticket=self.slot.unreserve(crate::invoke::Context::First(s),ADMIN,[self.slot.id(),0,0,0],fallback)?;
        self.host.retire(s)?;
        self.slot.drained(s)?;
        s.finish(1,ticket)
    }
}

impl Hosted {
    pub fn manager_space(&self)->u64 {self.handles[1].0}
    pub(super) fn bind_manager(&mut self,first:&mut Space<256>,h:u64,oid:u64)->Result<(View,View)>{
        self.verify(first)?;
        if self.thread.state!=State::Stopped || h!=self.manager_space() ||
            self.backend.binding.as_ref().is_none_or(|b|b.space!=self.handles[1].1) ||
            require(first,ADMIN,4,CTL|BIND)?.oid!=SPACE || first.partition()!=1{return Err(DENIED);}
        let manager=require(first,h,4,CTL|BIND|CREATE)?;
        // The bootstrap branch is never installed in a user's CSpace.
        let root=first.free_handle()?;
        first.install(root,oid,1,Q|4|8|CTL|CREATE,false)?;
        let local=&mut self.backend.local;
        if let Err(e)=local.install(shared::ROOT,oid,1,Q|8|CTL|CREATE,false){
            first.close(root)?;
            return Err(e);
        }
        Ok((manager,local.lookup(shared::ROOT)?))
    }
    pub fn running_manager<'a>(&'a self,s:&'a Space<256>)->Result<shared::Manager<'a>>{
        self.verify(s)?;
        self.access()?;
        let branch=require(&self.backend.local,shared::ROOT,1,CTL|CREATE)?;
        Ok(shared::Manager{space:self.handles[1].1,branch,active:core::marker::PhantomData})
    }
}

impl Resident {
    /// Borrow only for authenticated mailbox validation. No new carrier
    /// is installed and execution still requires an active reservation.
    pub(super) fn mailbox_owner(&mut self)->&mut Hosted { &mut self.host }
}
