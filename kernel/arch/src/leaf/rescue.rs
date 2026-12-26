//! Boot-CPU exercise of the approved pair of fixed-stack services. No
//! ordinary Go execution, external calls or dynamic imports in this profile.
use super::{PUBLIC_KEY,file};
use crate::{machine,paging::{BIG,PAGE,Tables},platform::{INITIAL,fail,log},preempt};
use glenda_core::{boot::BootInfo,carrier::{Hosted,HostedConfig,Resident}};
use glenda_module::assembly::{Index,Start,rescue::{self,Layout}};
use spin::Mutex;
use glenda_core::carrier::user_module::{WorkerLink,WorkerReceiver};
use glenda_module::assembly::{Grant,Installed};
type Result<T>=core::result::Result<T,&'static str>;

static TABLES:Mutex<Option<Tables>>=Mutex::new(None);
const VA:u64=0xffff_ffff_d000_0000;
const STACK:u64=65536;
const NS:u64=3_000_000;
// The VM product reserves 4ms per resident and retains the first
// subject's independent reservation. Never extend a running permit.
const VM_NS:u64=4_000_000;
pub(super) fn reserve(tables:Tables)->Result<()> {
    if TABLES.lock().replace(tables).is_some(){return Err("duplicate rescue arena");}
    Ok(())
}

#[unsafe(naked)]
unsafe extern "C" fn call(pc:u64,sp:u64,tls:u64,args:*const u64)->u64{
    core::arch::naked_asm!(
        "stp x19,x20,[sp,#-32]!",
        "str x30,[sp,#16]",
        "mov x19,sp",
        "mrs x20,tpidr_el0",
        "mov x16,x0",
        "mov sp,x1",
        "msr tpidr_el0,x2",
        "ldp x0,x1,[x3]",
        "ldp x2,x3,[x3,#16]",
        "msr daifclr,#2",
        "isb",
        "blr x16",
        "msr daifset,#2",
        "isb",
        "msr tpidr_el0,x20",
        "mov sp,x19",
        "ldr x30,[sp,#16]",
        "ldp x19,x20,[sp],#32",
        "ret",
    )
}
#[unsafe(naked)]
unsafe extern "C" fn denied(){
    core::arch::naked_asm!("mov x0,#-13","mov x1,xzr","mov x2,xzr","ret")
}
extern "C" fn bounds(_i:u64,_limit:u64)->!{fail("rescue bounds")}
extern "C" fn nil(_addr:u64,_unused:u64)->!{fail("rescue nil")}

pub(crate) struct Service {
    pub(crate) workers:Option<WorkerLink>,
    owner:Resident, cfg:HostedConfig, pa:u64, layout:Layout, id:u64,
    calls:u64, ticks:u64, period:u64, quantum:u64,
}
impl Service {
    #[inline(never)]
    fn publish(boot:&BootInfo<'_>,index:&Index<'_>,n:u32,tables:&mut Tables,pa:u64)->Result<Self>{
        let instance=index.instance(n)?;
        let m=index.module(instance.id)?;
        let blob=boot.modules().find(|b|b.kind==1 && b.id==m.id).ok_or("rescue file")?;
        let s=rescue::select(index,m.id,file(boot,blob)?,boot.machine())?;
        let win=boot.window_bytes();
        if win>BIG/2 || win<1024 {return Err("rescue windows");}
        let ns=if index.modules().len()==4{VM_NS}else{NS};
        let origin=if index.modules().len()==4 {VA+32*BIG} else {VA};
        let va=origin+u64::from(n-1)*4*BIG;
        let stack=va+BIG+PAGE;
        let tx=va+2*BIG;
        let direct=machine::DIRECT+pa;
        // SAFETY: The first subject holds exclusive ownership of these
        // disjoint, checked grants. No mapping except the RW/NX alias yet.
        let stage=unsafe{core::ptr::write_bytes(direct as *mut u8,0,(3*BIG) as usize);
            core::slice::from_raw_parts_mut(direct as *mut u8,BIG as usize)};
        let l=rescue::load(m.contract,s,boot.machine(),stage)?;
        let d=l.description;
        if boot.features() & d.required != d.required {return Err("rescue features");}
        let table=&mut stage[l.table..l.table+64];
        table[..16].copy_from_slice(b"GHT1\x01\0\0\0\x40\0\0\0\x02\0\0\0");
        table[16..48].copy_from_slice(&d.runtime);
        table[48..56].copy_from_slice(&(bounds as *const () as u64).to_le_bytes());
        table[56..].copy_from_slice(&(nil as *const () as u64).to_le_bytes());
        let id=0x100000000+u64::from(n);
        let start=Start{instance:id,generation:1,table:va+l.table as u64,metadata:va+l.metadata as u64,tls_base:va+l.tls as u64,tls_stride:256};

        let cfg=HostedConfig{
            code:[va,l.rx as u64],ro:[va+l.rx as u64,l.ro as u64],data:[va+(l.rx+l.ro) as u64,l.rw as u64],
            stack:[stack,STACK],tx,rx:tx+win,tls:start.tls_base,entry:va+l.entries[0] as u64,invoke_va:denied as *const () as u64,
        };
        // SAFETY: private unpublished RX initialization, disjoint from stage.
        let scratch=unsafe{core::slice::from_raw_parts_mut((direct+2*BIG+win) as *mut u8,win as usize)};
        let mut host=Hosted::register(&mut INITIAL.lock(),boot,&cfg,[pa,pa+BIG,pa+2*BIG],scratch).map_err(|_|"rescue 040A")?;
        let workers=if n==1 && index.modules().len()==4 {
            let link=WorkerLink::install(host.space_mut()).map_err(|_|"execution endpoint")?;
            let [(kind,index,handle,rights,binding_gen)]=link.grants(host.space_mut()).map_err(|_|"execution grant")?;
            let grant=Grant{kind,index,handle,rights,binding_gen,class:6};
            start.write(&mut stage[l.start..l.start+112],m,instance,d,&[grant],|h|
                (h==handle).then_some(Installed{instance:id,generation:1,grant,admin:false}))?;
            Some(link)
        }else{
            start.write(&mut stage[l.start..l.start+80],m,instance,d,&[],|_|None)?;
            None
        };
        machine::publish_code(direct,l.rx as u64);
        machine::disable_preemption();
        for i in 0..3 {tables.withdraw_ram(pa+i*BIG)?;}
        for (off,size,flags) in [(0,l.rx,5),(l.rx,l.ro,1),(l.rx+l.ro,l.rw,3)]{
            tables.map(tables.root,va+off as u64,pa+off as u64,size as u64,flags,0)?;
        }
        tables.map(tables.root,stack,pa+BIG,STACK,3,0)?;
        tables.map(tables.root,tx,pa+2*BIG,win,3,0)?;
        tables.map(tables.root,tx+win,pa+2*BIG+win,win,1,0)?;
        machine::activate(tables.root,tables.low);
        machine::enable_preemption();
        log(format_args!("GLENDA:RESCUE published role={n}"));
        let owner=host.reserve(&INITIAL.lock(),boot,machine::ticks(),ns).map_err(|_|"rescue reservation")?;
        Ok(Self{workers,owner,cfg,pa,layout:l,id,calls:0,ticks:0,period:boot.clock_scale().ticks_ceil(boot.first_period()),quantum:boot.clock_scale().ticks_ceil(ns)})
    }
    fn enter(&mut self,kind:usize,mut args:[u64;4],expected:u64)->Result<()>{
        let mut end=self.owner.boundary().map_err(|_|"rescue calendar")?;
        let mut started=0;
        let mut transferred=false;
        // Validation and acquisition run with ordinary interrupts enabled.
        // The exclusive root lock spans this non-reentrant handoff. No new
        // grant can be installed or revoked before actual activation.
        let enter=self.owner.enter_on(&INITIAL.lock(),||{
            machine::disable_preemption();
            machine::stop_timer().unwrap_or_else(|e|fail(e));
            preempt::withhold_first();
            transferred=true;
            let now=machine::ticks();
            if end<=now{end+=((now-end)/self.period+1)*self.period;}
            if end-now<self.quantum{
                while machine::ticks()<end {core::hint::spin_loop();}
            }
            started=machine::ticks();
            started
        });
        let (e,deadline)=enter.map_err(|_|{
            if transferred{
                preempt::restore_first();
                machine::enable_preemption();
            }
            "rescue permit"
        })?;
        let pc=self.cfg.code[0]+self.layout.entries[kind] as u64;
        if kind==0{if e.pc!=pc{return Err("rescue PC");} args=e.args;}
        let admitted=machine::ticks();
        if admitted >= deadline{
            self.owner.leave(&INITIAL.lock(),admitted).map_err(|_|"rescue setup fence")?;
            preempt::restore_first();
            machine::enable_preemption();
            log(format_args!("rescue permit setup start={started} end={deadline} now={admitted}"));
            return Err("rescue permit setup overrun");
        }
        preempt::arm_nested(deadline);
        // SAFETY: All seven addresses are verified RX positions within this
        // approved image. The carrier owns its stack and slot until return.
        let value=unsafe{call(pc,e.sp,e.tls,args.as_ptr())};
        let now=machine::ticks();
        self.ticks+=self.owner.leave(&INITIAL.lock(),now).map_err(|_|"rescue settlement")?;
        self.calls+=1;
        preempt::restore_first();
        machine::enable_preemption();
        if now>deadline{return Err("rescue overrun");}
        if value!=expected{
            log(format_args!("rescue id={} entry={kind} got={value:#x} expected={expected:#x}",self.id));
            return Err("rescue result");
        }
        Ok(())
    }
    fn phase(&mut self,i:usize)->Result<()>{
        self.enter(i,[self.id,1,i as u64,0],0)
    }
    fn start(&mut self)->Result<()>{
        log(format_args!("GLENDA:RESCUE start role={}",self.layout.description.role));
        self.enter(0,[0;4],0)?;
        self.phase(1)?;
        self.phase(1)?;
        self.enter(2,[self.id,2,2,0],u64::MAX)?;
        self.phase(2)
    }
    fn memory(&mut self,base:u64)->Result<()>{
        let p=self.cfg.tls+256;
        // SAFETY: The carrier is stopped. This mutable view ends before
        // each synchronous call and is never retained by the LLGo policy.
        let write=|i:u64,v:u64|unsafe{((p+8*i) as *mut u64).write_volatile(v)};
        let read=|i:u64|unsafe{((p+8*i) as *const u64).read_volatile()};
        write(4,1);write(5,BIG/PAGE);write(6,base);write(7,BIG);
        self.enter(6,[1,p,0,0],0)?;
        write(5,1);
        self.enter(6,[2,p,0,0],0)?;
        if read(9)!=65536 || read(8)!=BIG/PAGE-1{return Err("rescue page allocation");}
        self.enter(6,[3,p,0,0],0)?;
        self.enter(6,[3,p,0,0],!115)?;
        self.enter(6,[4,p,0,0],BIG/PAGE)?;
        if read(8)!=BIG/PAGE{return Err("rescue page release");}
        Ok(())
    }
    fn retire(mut self,tables:&mut Tables)->Result<()>{
        for i in 3..=5{self.phase(i)?;}
        let c=&self.cfg;
        let win=c.rx-c.tx;
        machine::disable_preemption();
        for ([va,len],flags) in [(c.code,5),(c.ro,1),(c.data,3)]{
            tables.withdraw_exact(va,self.pa+(va-c.code[0]),len,flags)?;
        }
        tables.withdraw_exact(c.stack[0],self.pa+BIG,STACK,3)?;
        tables.withdraw_exact(c.tx,self.pa+2*BIG,win,3)?;
        tables.withdraw_exact(c.rx,self.pa+2*BIG+win,win,1)?;
        machine::activate(tables.root,tables.low);
        for i in 0..3{
            let pa=self.pa+i*BIG;
            tables.map(tables.root,machine::DIRECT+pa,pa,BIG,3,0)?;
        }
        machine::activate(tables.root,tables.low);
        machine::enable_preemption();
        // SAFETY: No executable or writable service aliases remain.
        unsafe{core::ptr::write_bytes((machine::DIRECT+self.pa) as *mut u8,0,(3*BIG) as usize);}
        self.owner.retire(&mut INITIAL.lock(),preempt::first_online()).map_err(|_|"rescue drain")?;
        log(format_args!("GLENDA:RESCUE role={} calls={} ticks={} retired",self.layout.description.role,self.calls,self.ticks));
        Ok(())
    }
}
pub(super) fn run(boot:&BootInfo<'_>,bytes:&[u8],ram:(u64,u64,u64))->Result<()>{
    let approval=boot.modules().find(|b|b.id==4 && b.kind==2).ok_or("rescue approval")?;
    rescue::verify(bytes,file(boot,approval)?,boot.machine(),PUBLIC_KEY.ok_or("rescue authority")?)?;
    let index=rescue::parse(bytes)?;
    let mut tables=TABLES.lock().take().ok_or("missing rescue arena")?;
    let (handle,base,size)=ram;
    let pa=base.checked_next_multiple_of(BIG).ok_or("rescue alignment")?;
    if pa-base+7*BIG>size || 2*NS+boot.first_budget()>boot.first_period(){return Err("rescue capacity");}
    let lease=INITIAL.lock().admit(handle,0x210).map_err(|_|"rescue lease")?;
    log(format_args!("GLENDA:APPROVED GMI1 rescue"));
    let mut exec=Service::publish(boot,&index,1,&mut tables,pa)?;
    let mut mem=Service::publish(boot,&index,2,&mut tables,pa+3*BIG)?;
    if exec.layout.description.runtime!=mem.layout.description.runtime{return Err("rescue profile disagreement");}
    exec.start()?;
    mem.start()?;
    exec.enter(6,[1,0x120,0,0],6)?;
    exec.enter(6,[1,0,0,0],0)?;
    mem.memory(pa+6*BIG)?;
    mem.retire(&mut tables)?;
    exec.retire(&mut tables)?;
    INITIAL.lock().complete(lease).map_err(|_|"rescue release")?;
    log(format_args!("GLENDA:RESCUE scheduling=ok allocation=ok stale=denied"));
    Ok(())
}

// Resident services retain their registrations, private grants and runtime
// slots for the lifetime of this single-port boot product.
pub(crate) fn residents(boot:&BootInfo<'_>,index:&Index<'_>,tables:&mut Tables,pa:u64)->Result<[Service;2]>{
    if 2*VM_NS+boot.first_budget()>boot.first_period(){return Err("resident capacity");}
    let mut exec=Service::publish(boot,index,1,tables,pa)?;
    let mut memory=Service::publish(boot,index,2,tables,pa+3*BIG)?;
    if exec.layout.description.runtime!=memory.layout.description.runtime{return Err("resident runtime disagreement");}
    exec.start()?;
    memory.start()?;
    exec.enter(6,[1,0x120,0,0],6)?;
    exec.enter(6,[1,0,0,0],0)?;
    memory.memory(pa+6*BIG)?;
    log(format_args!("GLENDA:RESIDENT execution=online memory=online allocation=ok stale=denied"));
    Ok([exec,memory])
}

impl WorkerReceiver for Service {
    fn carrier(&mut self)->&mut Resident{&mut self.owner}
    fn execute(&mut self,w:&mut[u64;32])->core::result::Result<u64,i64>{
        self.policy(w).map_err(|e|{
            log(format_args!("execution policy: {e}"));
            glenda_core::cspace::STALE
        })
    }
}
impl Service {
    fn policy(&mut self,w:&mut[u64;32])->Result<u64>{
        if self.layout.description.role!=1||self.layout.description.cap_limit!=1{
            return Err("wrong policy role");
        }
        let p=self.cfg.tls+256;
        // SAFETY: the reserved 256-byte scratch area is private to this
        // stopped carrier. No references survive the LLGo invocation.
        unsafe{(p as *mut [u64;32]).write(*w)}
        let end=self.owner.boundary().map_err(|_|"policy calendar")?;
        preempt::reserve_vm_service()?;
        let (entry,deadline)=self.owner.enter_on(&INITIAL.lock(),||{
            let mut boundary=end;
            let now=machine::ticks();
            if boundary<=now {
                boundary+=((now-boundary)/self.period+1)*self.period;
                if boundary-now>=self.quantum{return now}
            }
            while machine::ticks()<boundary{core::hint::spin_loop()}
            machine::ticks()
        }).map_err(|_|"policy permit")?;
        let pc=self.cfg.code[0]+self.layout.entries[6] as u64;
        let args=[2,p,0,0];
        let value=if machine::ticks()<deadline{
            preempt::arm_nested(deadline);
            // SAFETY: trusted RX, TLS and stack came from the active
            // registration. A timer interrupt fences the execution.
            Some(unsafe{call(pc,entry.sp,entry.tls,args.as_ptr())})
        }else{None};
        let now=machine::ticks();
        self.ticks+=self.owner.leave(&INITIAL.lock(),now).map_err(|_|"policy settlement")?;
        preempt::release_vm_service()?;
        if now>deadline{return Err("policy execution overrun")}
        self.calls+=1;
        // SAFETY: the active permission is spent and this copy does not
        // publish a pointer to the caller or the private work area.
        unsafe{*w=(p as *const [u64;32]).read()}
        value.ok_or("policy setup overrun")
    }
}
