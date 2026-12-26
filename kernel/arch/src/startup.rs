//! Single-node bootstrap for an explicitly authorized application root.
//! The boot participant transfers its RAM lease to the service runner. No
//! service is entered before all required images have been authenticated.
use crate::{
    leaf, machine,
    paging::{BIG, PAGE, Tables},
    platform::{INITIAL, log},
};
use core::sync::atomic::{Ordering, fence};
use glenda_core::boot::BootInfo;
use glenda_module::{Approval, MAX_IMAGE, product::Personality};
use spin::Mutex;

#[cfg(target_arch = "aarch64")]
use glenda_module::product::Root;
#[cfg(target_arch = "aarch64")]
mod virtual_machine;
pub(crate) mod fabric;

type Result<T> = core::result::Result<T, &'static str>;
const SERVICE_VA: u64 = 0xffff_ffff_d000_0000;
const STACK_VA: u64 = 0xffff_ffff_e400_1000;
const STACK_BYTES: u64 = 256 << 10;
static TABLES: Mutex<Option<Tables>> = Mutex::new(None);

pub fn reserve(tables: Tables) -> Result<()> {
    if TABLES.lock().replace(tables).is_some() {
        return Err("startup repeated");
    }
    Ok(())
}

pub(crate) struct Ram {
    next: u64,
    end: u64,
}

impl Ram {
    /// Owned by the caller, not yet zeroed or suitable for publication.
    pub fn reserve(&mut self, bytes: u64, align: u64) -> Result<u64> {
        let pa = self
            .next
            .checked_next_multiple_of(align)
            .ok_or("startup alignment")?;
        self.next = pa
            .checked_add(bytes)
            .filter(|&e| e <= self.end)
            .ok_or("startup RAM exhausted")?;
        Ok(pa)
    }

    pub fn take(&mut self, bytes: u64, align: u64) -> Result<u64> {
        let pa = self.reserve(bytes, align)?;
        // SAFETY: This suffix is exclusively leased by the first subject,
        // mapped RW/NX, and never handed out a second time.
        unsafe {
            core::ptr::write_bytes((machine::DIRECT + pa) as *mut u8, 0, bytes as usize);
        }
        Ok(pa)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Service {
    entry: u64,
    pub stack: u64,
    data: (u64, u64),
}

impl Service {
    pub fn load(
        boot: &BootInfo<'_>,
        approval: &Approval<'_>,
        tables: &mut Tables,
        ram: &mut Ram,
        id: u32,
        slot: u64,
    ) -> Result<Self> {
        let module = boot
            .modules()
            .find(|m| m.id == id && m.kind == 1)
            .ok_or("startup service")?;
        let file = leaf::file(boot, module)?;
        Self::publish(tables,ram,slot,|va,scratch|approval.load(id,file,boot.machine(),va,scratch))
    }

    fn publish(tables:&mut Tables,ram:&mut Ram,slot:u64,load:impl FnOnce(u64,&mut[u8])->Result<glenda_module::Image>)->Result<Self>{
        let pa = ram.take(MAX_IMAGE, BIG)?;
        let direct = machine::DIRECT + pa;
        let va = SERVICE_VA + slot * MAX_IMAGE;
        // SAFETY: A fresh aligned, private and non-executable staging extent.
        let scratch =
            unsafe { core::slice::from_raw_parts_mut(direct as *mut u8, MAX_IMAGE as usize) };
        let image=load(va,scratch)?;
        let mut data = (0, 0);
        for s in &image.segments {
            if s.flags == 5 {
                machine::publish_code(direct + s.offset, s.bytes);
            }
            if s.flags == 3 {
                data = (va + s.offset, va + s.offset + s.bytes);
            }
        }
        tables.withdraw_ram(pa)?;
        for s in &image.segments {
            tables.map(
                tables.root,
                va + s.offset,
                pa + s.offset,
                s.bytes,
                s.flags,
                0,
            )?;
        }
        let stack = STACK_VA + slot * (STACK_BYTES + PAGE);
        let stack_pa = ram.take(STACK_BYTES, PAGE)?;
        tables.map(tables.root, stack, stack_pa, STACK_BYTES, 3, 0)?;
        machine::activate(tables.root, tables.low);
        log(format_args!(
            "GLENDA:SERVICE {} ready, private stack {} KiB",
            image.name,
            STACK_BYTES >> 10
        ));
        Ok(Self {
            entry: image.entry,
            stack: stack + STACK_BYTES,
            data,
        })
    }

    pub fn owns(&self, va: u64, bytes: u64) -> bool {
        va.checked_add(bytes).is_some_and(|end| {
            (va >= self.data.0 && end <= self.data.1)
                || (va >= self.stack - STACK_BYTES && end <= self.stack)
        })
    }

    pub fn invoke(&self, op: u64, argument: u64) -> u64 {
        fence(Ordering::Release);
        // SAFETY: The caller checked the method and its loan. The entry is
        // signed and the dedicated stack is held until synchronous return.
        let result = unsafe { leaf::glenda_leaf_call(self.entry, self.stack, op, argument) };
        fence(Ordering::Acquire);
        result
    }

    pub fn call(&self, words: &mut [u64]) -> Result<()> {
        fence(Ordering::Release);
        // SAFETY: Only a signed, checked entry may construct this object.
        // The exclusive service stack and Control buffer are live until the
        // call returns; the LLGo adapter cannot retain the Control borrow.
        let status = self.invoke(words.len() as u64, words.as_mut_ptr() as u64);
        fence(Ordering::Acquire);
        if status != 0 {
            return Err("startup adapter rejected call");
        }
        Ok(())
    }
}

pub fn launch(
    boot: &'static BootInfo<'static>,
    approval: &Approval<'_>,
    grant: (u64, u64, u64),
) -> Result<()> {
    let product = approval.product().ok_or("missing startup authority")?;
    if product.personality!=Personality::Native{return Err("virtual machine products require GMI1");}
    let count = boot.modules().filter(|m| m.kind == 1).count() as u32;
    let module = boot
        .modules()
        .find(|m| m.kind == 2 && m.id == count + 2)
        .ok_or("missing startup root")?;
    if boot.modules().count() != count as usize + 2 {
        return Err("unexpected startup root");
    }
    let root = product.root(leaf::file(boot, module)?)?;
    let mut tables = TABLES.lock().take().ok_or("startup tables")?;
    let (handle, base, bytes) = grant;
    let end = base
        .checked_add(bytes)
        .filter(|&e| {
            machine::DIRECT
                .checked_add(e)
                .is_some_and(|v| v <= boot.image_va())
        })
        .ok_or("startup RAM geometry")?;
    let mut ram = Ram { next: base, end };
    let _lease = INITIAL
        .lock()
        .admit(handle, 0x210)
        .map_err(|_| "startup RAM lease")?;

    crate::preempt::finish();
    let service = Service::load(boot, approval, &mut tables, &mut ram, 2, 0)?;
    log(format_args!(
        "GLENDA:STARTUP {:?} root={} bytes, available={} MiB",
        product.personality,
        root.bytes().len(),
        bytes >> 20
    ));
    fabric::prepare(boot,root,&mut tables,&mut ram)?;
    crate::user::application::launch(boot, approval, root, service, ram, tables)
}

#[cfg(target_arch="aarch64")]
pub(crate) fn virtual_product(boot:&'static BootInfo<'static>,index:glenda_module::assembly::Index<'_>,root:Root<'_>,grant:(u64,u64,u64))->Result<()> {
    use glenda_module::assembly::chimera::deployment;
    let kind=deployment::personality(&index)?;
    let bridge=root.get(deployment::ROOT)?;
    if bridge.get(6)!=Some(&if index.development(){1}else{4}){return Err("machine bridge slices");}
    let selected=glenda_module::select_elf(bridge,boot.machine(),false)?;
    let mut tables=TABLES.lock().take().ok_or("machine tables")?;
    let (handle,base,bytes)=grant;
    let end=base.checked_add(bytes).filter(|&e|machine::DIRECT.checked_add(e).is_some_and(|v|v<=boot.image_va())).ok_or("machine RAM")?;
    let mut ram=Ram{next:base,end};
    // The root and mandatory resident modules retain this lease until halt.
    let _lease=INITIAL.lock().admit(handle,0x210).map_err(|_|"resident RAM")?;
    let [execution,_memory]=leaf::rescue::residents(boot,&index,&mut tables,ram.take(7*BIG,BIG)?)?;
    crate::preempt::finish();
    let service=Service::publish(&mut tables,&mut ram,0,|va,scratch|{
        let image=glenda_module::materialize(selected,boot.machine(),va,scratch)?;
        Ok(glenda_module::Image{name:"chimera",..image})
    })?;
    log(format_args!("GLENDA:STARTUP {:?} root={} bytes, available={} MiB",kind,root.bytes().len(),bytes>>20));
    virtual_machine::run(boot,kind,root,service,execution,&mut ram,&mut tables)?;
    log(format_args!("GLENDA:STOPPED {:?}",kind));
    machine::shutdown()
}
