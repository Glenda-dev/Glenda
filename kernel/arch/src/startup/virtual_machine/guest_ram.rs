//! Synchronous monitor loans, outside guest execution. No guest translation
//! or host pointer is ever returned to the monitor.
use super::*;
mod pins;
mod continuation;
pub(super) use continuation::Continuation;
pub(super) use pins::loan;
use glenda_core::hypervisor::{Domain, Leaf, PinnedRam, Run};
use glenda_go_runtime::handoff::{Carrier, Machine, Ticket};
use glenda_core::invoke::{DENIED, RANGE};

const ALIAS: u64 = 0xffff_fffe_8000_0000;
pub(super) struct Provider<'a> {
    pub boot:&'a BootInfo<'a>, pub client: Option<(&'a [u8],u64)>,
    pub tables: &'a mut Tables,
    pub cfg: Config,
    pub continuation:Continuation<'a>,
    pub last:Option<Ticket>,
    pub carrier: Carrier<'a,Service>,
    pub pending: Option<(Run,Ticket)>,
    pub stopped: bool,
    pub resumes: u64,
    pub pause: bool,
    pub links: bool,
    pub ready_bells:u64,
    pub management: &'a mut super::manager::Manager,
    pub khi: bool,
    pub idle: Option<super::idle::Lane>,
    pub count: &'a mut u64,
}

// Stored only during the synchronous LLGo entry. The unique mutable borrows
// are suspended until the callback returns and the record has been cleared.
// The lock also excludes retirement while a bounded copy holds its pin.
struct Scope {
    tables: usize,
    owner: usize,
    cfg: Config,
}
static ACTIVE: Mutex<Option<Scope>> = Mutex::new(None);

fn identity(run: Run) -> Machine {
    Machine { thread: run.caller.thread, principal: run.caller.principal,
        execution: run.caller.exec_gen }
}

// The private service ABI has two explicit resume dispatches. All live
// values (including the exit receipt) are scalars in non-heap records.
fn transfer_runner(service:&Service,run:Run, ticket:Ticket,exit:u64,receipt:u64)->Result<u64> {
    let mut words=[0u64;16];
    words[..8].copy_from_slice(&[
        if exit==0 {8} else {9}, run.id, run.generation, run.caller.thread,
        run.caller.principal, run.caller.exec_gen, ticket.sequence(), exit,
    ]);
    words[8]=receipt;
    service.call(&mut words)?;
    if words[0]!=0 {return Err("VM1 Go handoff refused");}
    Ok(words[8])
}

impl Provider<'_> {
    pub(super) fn drain(&mut self)->Result<()> {
        let entries=self.carrier.retire().map_err(|_|"VM1 Go retirement")?;
        if self.pending.is_some() || self.stopped || self.resumes!=entries || entries==0 {
            return Err("VM1 unfinished Go runner");
        }
        let old=self.last.take().ok_or("missing terminal ticket")?;
        if self.carrier.complete(old,1)!=Err(glenda_go_runtime::Error::Stale){return Err("late Go callback accepted")}
        self.continuation.retire(&self.carrier).map_err(|_|"remaining Go retention")?;
        log(format_args!("GLENDA:VM1 STW roots=1 reachable=2 reclaimed=1 completed_during_stw=1 released=2 stale=1"));
        log(format_args!("GLENDA:VM1 Go handoffs={entries} resumes={} suspended_scan=1",self.resumes));
        Ok(())
    }
}

impl hypervisor::Monitor for Provider<'_> {
    fn links(&self)->bool {self.links}
    fn ready_bells(&self)->u64 {self.ready_bells}
    fn suspend(&mut self, run: Run)->Result<()> {
        if run.caller.direct || self.pending.is_some() || ACTIVE.lock().is_some() {
            return Err("VM1 live service loan");
        }
        let ticket=self.carrier.suspend(identity(run),|service,ticket|{
            let receipt=transfer_runner(service,run,ticket,0,0).map_err(|_|glenda_go_runtime::Error::State)?;
            self.continuation.publish(ticket,receipt)
        }).map_err(|_|"VM1 Go suspend")?;
        self.pending=Some((run,ticket));
        if self.resumes==0 {
            self.carrier.stop_mutators();
            self.stopped=true;
            self.continuation.scan(&self.carrier).map_err(|_|"VM1 suspended heap scan")?;
        }
        Ok(())
    }
    fn resume(&mut self, run: Run, exit:u64)->Result<()> {
        let (expected,ticket)=self.pending.ok_or("VM1 missing pinned runner")?;
        if run!=expected || exit==0 {return Err("VM1 wrong pinned runner");}
        // Revoke execution and record completion before the collector
        // releases ordinary mutators. It cannot delay the hardware stop.
        self.carrier.complete(ticket,exit).map_err(|_|"VM1 stale Go result")?;
        if self.stopped {
            if self.carrier.resume(identity(run),ticket,|_,_,_|())!=Err(glenda_go_runtime::Error::State){
                return Err("Go resumed during STW")
            }
            self.carrier.resume_mutators();
            self.stopped=false;
        }
        self.carrier.resume(identity(run),ticket,|service,value,root|{
            if value!=exit {return Err("VM1 invalid resume frame");}
            let receipt=self.continuation.consume(ticket,root).map_err(|_|"VM1 managed continuation")?;
            if transfer_runner(service,run,ticket,value,receipt)?!=0{return Err("unconsumed resume receipt")}
            Ok(())
        }).map_err(|_|"VM1 Go permit")??;
        self.last=Some(ticket);
        self.pending=None;
        self.resumes+=1;
        Ok(())
    }
    fn quiesce(&mut self, root:u64)->Result<()> {
        if self.khi { Ok(()) } else { pins::drain(root) }
    }
    fn retired(&mut self, r: &hypervisor::Report) {
        if self.khi {
            let s = &r.sample;
            if s.count != 0 {
                log(format_args!("GLENDA:KHI EL1 sample count={} min_pc={} max_pc={} sp_offset={} invalid={}",
                    s.count,s.min_pc,s.max_pc,s.sp_offset,s.invalid));
                if s.neon != 0 {
                    log(format_args!("GLENDA:KHI NEON sampled={}",s.neon));
                }
            }
            log(format_args!("GLENDA:KHI SPI64 kind={} changes={} bells={} wakes={}",
                if self.links { 2 } else { 0 },r.lines,r.bells,r.bell_wakes));
        }
        if self.links {
            log(format_args!("GLENDA:LINKS root={} traps={} exits={} bells={} wakes={} lines={} retired={} stale={}",
                r.root,r.entries,r.entries-r.bells,r.bells,r.bell_wakes,r.lines,r.retired_links,r.stale_links));
        }
        if self.cfg.arg1 == 0 {
            log(format_args!(
                "GLENDA:VM1 retired root={} host_mask={} leaves={} entries={} budget_irq={} wfi={} wake={} wait_0703={} wait_retired={} sgi={} on={} off={} ticks0={} ticks1={} demand_creates={} demand_joins={}",
                r.root,
                r.host_mask,
                r.ipa_leaves,
                r.entries,
                r.budget_exits,
                r.wfi,
                r.wake,
                r.wait_0703,
                r.wait_retired,
                r.sgi,
                r.on,
                r.off,
                r.charged[0],
                r.charged[1], r.demand_creates, r.demand_joins
            ));
        }
    }
    fn call(&mut self, words: &mut [u64; 16], owner: &mut Domain) -> Result<()> {
        if self.pause && matches!(words[0], 1 | 2) {
            // The signed serial test transport pauses one outstanding
            // MMIO exit, then completes it using the original runner.
            self.pause = false;
            let charged = owner.charged_ticks();
            let start = machine::ticks();
            let before = owner.vm.virtual_count(start);
            owner.gate(3, start).map_err(|_| "VM1 pause")?;
            let delay = owner.vm.info()[9].div_ceil(10);
            let deadline = start.checked_add(delay).ok_or("VM1 pause overflow")?;
            machine::arm_timer(deadline)?;
            machine::wait_until_timer(deadline)?;
            let now = machine::ticks();
            owner.gate(2, now).map_err(|_| "VM1 resume")?;
            let elapsed = owner.vm.virtual_count(now).wrapping_sub(before);
            if elapsed < delay || charged != owner.charged_ticks() {
                return Err("VM1 pause charge");
            }
            log(format_args!("GLENDA:VM1 pause ticks={elapsed} charged=0"));
        }
        {
            let mut guard = ACTIVE.lock();
            if guard.is_some() {
                return Err("VM1 nested monitor");
            }
            *guard = Some(Scope {
                tables: core::ptr::from_mut(self.tables) as usize,
                owner: core::ptr::from_mut(owner) as usize,
                cfg: self.cfg,
            });
        }
        let op = words[0];
        *self.count += 1;
        let result = self.carrier.with_permit(|service|service.call(words));
        *ACTIVE.lock() = None;
        result.map_err(|_|"VM1 call without Go permit")??;
        if words[0] != 0 {
            return Err("VM1 provider rejected command");
        }
        if self.khi && op == 4 && words[10] == 3 {
            super::observe_block(words);
        }
        if self.khi && op == 4 && words[10] == 2 {
            use super::idle::Step;
            let charged = owner.charged_ticks();
            let mut lane=self.idle.take().ok_or("KHI concurrent idle")?;
            lane.park(words,self.boot.clock_hz(),|step| {
                match step {
                    Step::Poll(w) => {
                        w[13]=owner.vm.virtual_count(machine::ticks());
                        self.call(w,owner)?;
                    }
                    Step::Recall => {
                        owner.gate(3,machine::ticks()).map_err(|_|"KHI idle pause")?;
                        owner.gate(2,machine::ticks()).map_err(|_|"KHI idle resume")?;
                    }
                }
                if owner.charged_ticks()!=charged {return Err("KHI idle charged")}
                Ok(())
            })?;
            self.idle=Some(lane);
        }
        if self.links && !self.khi && matches!(op,1|2|3|11) {
            self.ready_bells=words[12];
        }
        if (self.khi && op == 4 && words[9] == 1) || (!self.khi && matches!(op, 1 | 2)) {
            self.management.observe()?;
        }
        if self.khi && super::channels::ready(){self.management.step_exports(self.boot,self.client,self.tables)?;}
        Ok(())
    }
}

pub(super) fn seal(tables: &mut Tables, cfg: Config) -> Result<()> {
    tables
        .prepare(tables.root, ALIAS, false, 0)
        .map_err(|_| "VM1 copy aperture")?;
    for off in (0..cfg.ram_bytes).step_by(BIG as usize) {
        tables.withdraw_ram(cfg.ram_pa + off)?;
    }
    Ok(())
}

struct Pin<'a> {
    tables: &'a mut Tables,
    pa: u64,
    leaf: Leaf,
}

impl Pin<'_> {
    fn copy(
        &mut self,
        offset: u64,
        buf: *mut u8,
        n: usize,
        write: bool,
    ) -> core::result::Result<(), i64> {
        let pa = self.pa.checked_add(offset).ok_or(RANGE)?;
        let within = pa & (PAGE - 1);
        if n == 0 || n > 992 || within + n as u64 > PAGE || offset + n as u64 > self.leaf.bytes {
            return Err(RANGE);
        }
        let desc = machine::leaf(pa - within, if write { 3 } else { 1 }, 0, false);
        self.tables.set_leaf(self.tables.root, ALIAS, desc)?;
        machine::invalidate_alias(ALIAS);
        let slot = (ALIAS + within) as *mut u8;
        macro_rules! scalar {
            ($atomic:ty,$value:ty) => {{
                let cell = <$atomic>::from_ptr(slot.cast());
                if write {
                    cell.store(buf.cast::<$value>().read_unaligned(), Ordering::Release);
                } else {
                    buf.cast::<$value>()
                        .write_unaligned(cell.load(Ordering::Acquire));
                }
            }};
        }
        use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64};
        // SAFETY: The live stage-2 table authenticated this ordinary frame.
        // The checked slice is disjoint private monitor or Control storage.
        // Naturally aligned scalars are single release/acquire operations.
        unsafe {
            match n {
                1 => scalar!(AtomicU8, u8),
                2 if pa & 1 == 0 => scalar!(AtomicU16, u16),
                4 if pa & 3 == 0 => scalar!(AtomicU32, u32),
                8 if pa & 7 == 0 => scalar!(AtomicU64, u64),
                _ if write => core::ptr::copy_nonoverlapping(buf, slot, n),
                _ => core::ptr::copy_nonoverlapping(slot, buf, n),
            }
        }
        if self.tables.set_leaf(self.tables.root, ALIAS, 0).is_err() {
            crate::platform::fail("VM1 copy alias quarantine");
        }
        machine::invalidate_alias(ALIAS);
        Ok(())
    }
}

impl PinnedRam for Pin<'_> {
    fn leaf(&self) -> Leaf {
        self.leaf
    }
    fn read(&mut self, offset: u64, out: &mut [u8]) -> core::result::Result<(), i64> {
        self.copy(offset, out.as_mut_ptr(), out.len(), false)
    }
    fn write(&mut self, offset: u64, data: &[u8]) -> core::result::Result<(), i64> {
        self.copy(offset, data.as_ptr().cast_mut(), data.len(), true)
    }
}

pub(super) fn transfer(gpa: u64, write: bool, data: &mut [u8]) -> core::result::Result<(), i64> {
    if !(1..=992).contains(&data.len()) || (gpa & (PAGE - 1)) + data.len() as u64 > PAGE {
        return Err(RANGE);
    }
    let mut guard = ACTIVE.lock();
    let scope = guard.as_mut().ok_or(DENIED)?;
    // SAFETY: Provider::call retains both borrows under this lock, on
    // the single startup CPU. The exact Config owns the pinned tables.
    let (owner, tables, leaf, pa) = unsafe {
        let owner = &mut *(scope.owner as *mut Domain);
        let tables = &mut *(scope.tables as *mut Tables);
        let (leaf, pa) = scope
            .cfg
            .resolve(owner.vm.info()[0], gpa)
            .map_err(|_| DENIED)?;
        (owner, tables, leaf, pa)
    };
    if scope.cfg.arg1==0 {pins::access(leaf,gpa,data,write)?;}
    let mut pin = Pin { tables, pa, leaf };
    if write
        && scope.cfg.arg1 != 0
        && matches!(leaf.base, 0x5fc03000 | 0x5fc05000)
        && leaf.bytes == PAGE
        && leaf.rights == 32
    {
        // KHI provider-owned used/events pages are read-only to EL1.
        // Publication exercises the producer's own RAM authority, never
        // a widened VmWrite right on a read-only guest leaf.
        return pin.write(gpa - leaf.base, data);
    }
    owner.transfer(gpa, write, data, &mut pin)
}
