//! Boot-only execution of approved native leaf routines, before SMP starts.
//! They run with kernel privilege and must obey their C ABI. This is not a
//! general module manager or a grant of execution authority to other files.

pub(super) mod chain;
mod receive;
#[cfg(target_arch="aarch64")]
pub(super) mod rescue;
pub(super) use receive::{ReceiveJob, direct_receive, settle};

pub(super) fn map_receive(
    tables: &mut Tables,
    image: &Image,
    peer: bool,
) -> Result<(), &'static str> {
    if image.name != glenda_module::GO_DIAGNOSTIC {
        return Err("native role");
    }
    let half = MAX_IMAGE / 2;
    let offset = if peer { half } else { 0 };
    ARENA
        .get()
        .ok_or("native arena")?
        .map_code(tables, image, offset, half)
}

use crate::{
    machine,
    paging::{PAGE, Tables},
    platform::{BASE, log},
};
use glenda_core::boot::{BootInfo, MMIO, MODULE, Memory, Module};
use glenda_module::{Image, MAX_IMAGE};
use sha2::{Digest, Sha256};
use spin::Once;

const FILES: u64 = BASE + 0x2000_0000;
const CODE: u64 = BASE + 0x5000_0000;
const STACK: u64 = BASE + 0x6000_0000;
const BLOCK: u64 = BASE + 0x6100_0000;
const STACK_BYTES: u64 = 128 << 10;
const TABLE_BYTES: u64 = 1 << 20;
const PUBLIC_KEY: Option<&str> = option_env!("GLENDA_MODULE_PUBLIC");
struct Arena {
    root: u64,
    low: u64,
    region: Memory,
    probe: Option<Probe>,
}

/// This QEMU-only path uses an untranslated coherent bus. Pin two dedicated
/// pages until poweroff, outside the reusable module arena, even on failure.
struct Probe {
    registers: Memory,
    dma: u64,
    data: u64,
}

impl Probe {
    fn prepare(boot: &BootInfo<'_>, tables: &mut Tables) -> Result<Option<Self>, &'static str> {
        // Only slot 4's modern PCI BAR is a block grant on Q35. Its
        // registers are disjoint from the two DMA pages in the leaf ABI.
        let va = match boot.machine() {
            62 | 258 => crate::resident::BLOCK_BAR,
            183 | 243 => BLOCK,
            _ => return Err("unexpected MMIO platform"),
        };
        let Some(registers) = boot.memory().find(|r| r.va == va) else {
            return Ok(None);
        };
        let pa = registers.pa;
        let valid = match boot.machine() {
            62 | 258 => {
                registers.bytes == 4 * PAGE
                    && pa != 0
                    && pa < 1 << 48
                    && pa.is_multiple_of(4 * PAGE)
            }
            183 => registers.bytes == PAGE && pa == 0x0a00_0000,
            243 => registers.bytes == PAGE && pa == 0x1000_1000,
            _ => false,
        };
        if !valid || registers.kind != MMIO || registers.flags != 3 || registers.attr != 2 {
            return Err("invalid diagnostic window");
        }
        let dma = tables.allocate()?;
        let buffer = tables.allocate()?;
        if buffer != dma + PAGE {
            return Err("noncontiguous diagnostic RAM");
        }
        Ok(Some(Self {
            registers,
            dma,
            data: tables.page_va(buffer)?,
        }))
    }

    fn finish(&self, status: u64) -> Result<(), &'static str> {
        match status {
            0 => return Ok(()),
            1 => (),
            other => {
                log(format_args!("block diagnostic error {other}"));
                return Err("block read or reset");
            }
        }
        // SAFETY: The audited driver has acquired the entire completion
        // and confirmed reset. This coherent page is still privately pinned.
        let page = unsafe { &*(self.data as *const [u8; PAGE as usize]) };
        log(format_args!("GLENDA:BLOCK_READ {:x}", Sha256::digest(page)));
        Ok(())
    }
}

static ARENA: Once<Arena> = Once::new();

pub fn prepare(boot: &BootInfo<'_>, mut tables: Tables) -> Result<(), &'static str> {
    if boot.modules().any(|m|m.id>1 && m.kind==2) && boot.modules().any(|m|m.kind==1) {
        #[cfg(target_arch="aarch64")]
        if let Some(index)=boot.modules().find(|m|m.id==1 && m.kind==2)
            && file(boot,index)?.starts_with(b"GMI1"){
            if glenda_module::assembly::chimera::deployment::candidate(file(boot,index)?) {
                return crate::startup::reserve(tables);
            }
            return rescue::reserve(tables);
        }
        return crate::startup::reserve(tables);
    }
    let count = boot.modules().filter(|m| m.kind == 1).count();
    if count > glenda_module::NAMES.len() {
        return Err("module count");
    }
    if count == 0 {
        return Ok(());
    }
    // Leave both stack guards and the code window unmapped in the host.
    if boot.memory().any(|r| {
        let end = r.va + r.bytes;
        r.va != 0
            && ((r.va < CODE + MAX_IMAGE && end > CODE)
                || (r.va < STACK + STACK_BYTES + PAGE && end > STACK - PAGE))
    }) {
        return Err("leaf VA collision");
    }
    let root = tables.root;
    let low = tables.low;
    let probe = Probe::prepare(boot, &mut tables)?;
    let region = tables.take_tail(TABLE_BYTES + STACK_BYTES + MAX_IMAGE)?;
    ARENA.call_once(|| Arena {
        root,
        low,
        region,
        probe,
    });
    Ok(())
}

pub(super) fn file<'a>(boot: &'a BootInfo<'_>, module: Module) -> Result<&'a [u8], &'static str> {
    let region = boot
        .memory()
        .find(|r| {
            r.kind == MODULE
                && r.resource == module.id
                && module.flags == 1
                && r.flags == 33
                && r.attr == 0
                && r.pa == module.pa
                && r.va >= FILES
                && r.va + r.bytes <= CODE
                && module.bytes <= r.bytes
        })
        .ok_or("module file mapping")?;
    // SAFETY: The validated physical ranges are disjoint. The host root
    // maps these file pages R/NX. The exact length excludes page padding.
    Ok(unsafe { core::slice::from_raw_parts(region.va as *const u8, module.bytes as usize) })
}

impl Arena {
    fn verify_clear(&self) -> Result<(), &'static str> {
        // SAFETY: As in clear(), only the boot CPU owns this extent and
        // its former code and stack mappings have been retired.
        let pages = unsafe {
            core::slice::from_raw_parts(
                self.region.va as *const [u8; PAGE as usize],
                (self.region.bytes / PAGE) as usize,
            )
        };
        if pages.iter().any(|page| page != &[0; PAGE as usize]) {
            return Err("Go retired RAM");
        }
        Ok(())
    }

    fn clear(&self) {
        // SAFETY: The host root is active, all temporary translations have
        // retired and the boot CPU exclusively owns this RW/NX suffix.
        unsafe {
            core::ptr::write_bytes(self.region.va as *mut u8, 0, self.region.bytes as usize);
            core::arch::asm!("", options(nostack));
        }
    }

    fn load(
        &self,
        boot: &BootInfo<'_>,
        index: &glenda_module::Approval<'_>,
        module: Module,
    ) -> Result<Image, &'static str> {
        let bytes = file(boot, module)?;
        let va = self.region.va + TABLE_BYTES + STACK_BYTES;
        // SAFETY: This exclusive staging extent is RAM in the ordinary root.
        // The borrow ends before changing roots. No other processor runs yet.
        let dest = unsafe { core::slice::from_raw_parts_mut(va as *mut u8, MAX_IMAGE as usize) };
        index.load(module.id, bytes, boot.machine(), CODE, dest)
    }

    fn tables(&self, boot: &BootInfo<'_>, heap: bool) -> Result<Tables, &'static str> {
        let mut tables = Tables::temporary(
            boot,
            Memory {
                bytes: TABLE_BYTES,
                ..self.region
            },
        )?;
        #[cfg(target_arch = "x86_64")]
        for r in boot
            .memory()
            .filter(|r| r.kind == MMIO && r.va == machine::APIC)
        {
            tables.map(tables.root, r.va, r.pa, r.bytes, r.flags, r.attr)?;
        }
        let stack_pa = self.region.pa + TABLE_BYTES;
        // Only the signed diagnostic needs a small, disjoint RW/NX heap
        // and sample buffer below the inner, unmapped stack guard.
        let reserved = if heap {
            tables.map(tables.root, STACK, stack_pa, receive::DATA, 3, 0)?;
            let start = receive::DATA + PAGE;
            let gap = receive::GAP;
            let low = gap.checked_sub(start).ok_or("Go carrier capacity")?;
            let high = STACK_BYTES
                .checked_sub(gap + PAGE)
                .ok_or("Go carrier capacity")?;
            if low < 48 << 10 || high < 48 << 10 {
                return Err("Go carrier capacity");
            }
            tables.map(tables.root, STACK + start, stack_pa + start, low, 3, 0)?;
            gap + PAGE
        } else {
            0
        };
        tables.map(
            tables.root,
            STACK + reserved,
            stack_pa + reserved,
            STACK_BYTES - reserved,
            3,
            0,
        )?;
        if heap {
            for guard in [
                STACK + receive::DATA,
                STACK + receive::GAP,
                STACK + STACK_BYTES,
            ] {
                if tables
                    .lookup(tables.root, guard)
                    .map_err(|_| "Go guard lookup")?
                    .0
                    != 0
                {
                    return Err("Go stack guard");
                }
            }
        }
        Ok(tables)
    }

    fn map_code(
        &self,
        tables: &mut Tables,
        image: &Image,
        offset: u64,
        limit: u64,
    ) -> Result<(), &'static str> {
        if offset.checked_add(limit).is_none_or(|end| end > MAX_IMAGE) {
            return Err("leaf extent");
        }
        let code_pa = self.region.pa + TABLE_BYTES + STACK_BYTES + offset;
        let mut executable = false;
        for s in &image.segments {
            if !matches!(s.flags, 1 | 3 | 5)
                || s.bytes == 0
                || s.offset.checked_add(s.bytes).is_none_or(|end| end > limit)
            {
                return Err("leaf segment");
            }
            let va = CODE + offset + s.offset;
            tables.map(tables.root, va, code_pa + s.offset, s.bytes, s.flags, 0)?;
            if s.flags == 5 {
                executable |= (va..va + s.bytes).contains(&image.entry);
                machine::publish_code(
                    self.region.va + TABLE_BYTES + STACK_BYTES + offset + s.offset,
                    s.bytes,
                );
            }
        }
        if !executable {
            return Err("leaf entry");
        }
        Ok(())
    }

    fn execute(
        &self,
        boot: &BootInfo<'_>,
        image: Image,
        retired: &mut Option<receive::Retired>,
    ) -> Result<&'static str, &'static str> {
        let ordinary = match image.name {
            glenda_module::GO_DIAGNOSTIC => None,
            "execution" => Some((0x28, 4)),
            "virtio-blk" => Some(((1 << 32) | (1 << 9) | (1 << 28), (1 << 32) | (1 << 9))),
            _ => return Err("unknown leaf ABI"),
        };
        let mut tables = self.tables(boot, ordinary.is_none())?;
        let probe = self.probe.as_ref().filter(|_| image.name == "virtio-blk");
        if let Some(p) = probe {
            let r = p.registers;
            tables.map(tables.root, r.va, r.pa, r.bytes, r.flags, r.attr)?;
            tables.map(tables.root, BLOCK + PAGE, p.dma, 2 * PAGE, 3, 0)?;
        }
        self.map_code(&mut tables, &image, 0, MAX_IMAGE)?;
        machine::activate(tables.root, tables.low);
        let result = if let Some((argument, expected)) = ordinary {
            // SAFETY: Signature, machine and RX entry were checked. The C ABI
            // uses a guarded stack while the kernel return path remains pinned.
            let (value, empty, read) = unsafe {
                (
                    glenda_leaf_call(image.entry, STACK + STACK_BYTES, 1, argument),
                    glenda_leaf_call(image.entry, STACK + STACK_BYTES, 1, 0),
                    probe.map(|p| glenda_leaf_call(image.entry, STACK + STACK_BYTES, 2, p.dma)),
                )
            };
            if (value, empty) == (expected, 0) {
                Ok(read)
            } else {
                Err("leaf result")
            }
        } else {
            *retired = Some(receive::run(&image, tables.bytes_used(), retired.as_ref()));
            Ok(None)
        };
        let active = machine::root();
        machine::activate(self.root, self.low);
        if machine::root() != self.root || active != tables.root {
            return Err("leaf root");
        }
        let read = result?;
        log(format_args!("GLENDA:MODULE {}", image.name));
        if let (Some(p), Some(status)) = (probe, read) {
            p.finish(status)?;
        }
        Ok(image.name)
    }
}

unsafe extern "C" {
    pub(super) fn glenda_leaf_call(entry: u64, stack: u64, reason: u64, argument: u64) -> u64;
}

pub fn run(boot: &'static BootInfo<'static>, ram: (u64, u64, u64)) -> Result<(), &'static str> {
    let index = boot
        .modules()
        .find(|m| m.kind == 2 && m.id == 1)
        .ok_or("missing boot.index")?;
    let count = boot.modules().filter(|m| m.kind == 1).count();
    let bytes=file(boot,index)?;
    if bytes.starts_with(b"GMI1"){
        #[cfg(target_arch="aarch64")]
        if count==4 && boot.modules().count()==7{
            use glenda_module::assembly::chimera::deployment;
            let claim=boot.modules().find(|b| b.id==6 && b.kind==2).ok_or("missing machine approval")?;
            let sig=file(boot,claim)?;
            let index=deployment::verify(bytes,sig,boot.machine(),PUBLIC_KEY.ok_or("missing machine authority")?)?;
            for m in index.modules(){
                let b=boot.modules().find(|b|b.id==m.id && b.kind==1).ok_or("missing approved module")?;
                deployment::delivery(&index,m.id,file(boot,b)?)?;
            }
            let payload=boot.modules().find(|b|b.id==7 && b.kind==2).ok_or("missing machine root")?;
            let root=deployment::root(file(boot,payload)?,sig)?;
            log(format_args!("GLENDA:APPROVED GMI1 Chimera modules=4 instances=4 bindings=2"));
            return crate::startup::virtual_product(boot,index,root,ram);
        }
        #[cfg(target_arch="aarch64")]
        if count==2 && boot.modules().count()==4{
            return rescue::run(boot,bytes,ram);
        }
        if count!=0 || boot.modules().count()!=2{return Err("unsupported GMI1 delivery");}
        let approval=boot.modules().find(|m|m.id==2 && m.kind==2).ok_or("missing GMI1 approval")?;
        glenda_module::assembly::minimal::verify(bytes,file(boot,approval)?,boot.machine(),
            PUBLIC_KEY.ok_or("missing module authority")?)?;
        log(format_args!("GLENDA:APPROVED GMI1 minimal"));
        return Ok(());
    }
    let manifest = glenda_module::Approval::verify(
        bytes,
        count,
        PUBLIC_KEY.ok_or("missing module authority")?,
    )?;
    log(format_args!("GLENDA:APPROVED"));
    if let Some(product)=manifest.product() {
        product.check_machine(boot.machine())?;
        if product.personality.service().is_some() {
            return crate::startup::launch(boot,&manifest,ram);
        }
    }
    if let Some(p)=manifest.product() && p.personality==glenda_module::product::Personality::LinuxFabric {
        let module=boot.modules().find(|m|m.kind==2 && m.id==count as u32+2).ok_or("Linux fabric root")?;
        if boot.modules().count()!=count+2{return Err("Linux fabric module set")}
        p.root(file(boot,module)?)?;
        return crate::resident::run(boot,&manifest,ram);
    }
    if boot.modules().any(|m| m.id>1 && m.kind==2) {
        return Err("unexpected root volume");
    }
    if manifest.contains("linux-persona") {
        return crate::resident::run(boot, &manifest, ram);
    }
    if count == 0 {
        return Ok(());
    }
    let arena = ARENA.get().ok_or("missing leaf arena")?;
    arena.clear();
    if manifest.contains(glenda_module::GO_CHAIN[0]) {
        log(format_args!(
            "GLENDA:CHAIN_ID machine={} index={:x}",
            machine::MACHINE,
            Sha256::digest(file(boot, index)?)
        ));
        let result = chain::run(arena, boot, &manifest, ram);
        arena.clear();
        result?;
        for name in glenda_module::GO_CHAIN.into_iter().rev() {
            log(format_args!("GLENDA:UNLOAD {name}"));
        }
        return Ok(());
    }
    for module in boot.modules().filter(|m| m.kind == 1) {
        let mut retired = None;
        let rounds = if manifest.contains(glenda_module::GO_DIAGNOSTIC) {
            log(format_args!(
                "GLENDA:GO_ID machine={} index={:x}",
                machine::MACHINE,
                Sha256::digest(file(boot, index)?)
            ));
            crate::carrier::run(
                boot,
                Memory {
                    bytes: TABLE_BYTES,
                    ..arena.region
                },
                arena.low,
                ram,
            )?;
            16
        } else {
            1
        };
        for _ in 0..rounds {
            let result = arena.load(boot, &manifest, module).and_then(|image| {
                if image.name == glenda_module::GO_DIAGNOSTIC && retired.is_none() {
                    receive::native(boot, arena, ram, &image, false)?;
                    receive::native(boot, arena, ram, &image, true)?;
                    // The two services have independent copies of all
                    // segments, including the module-global root table.
                    let half = MAX_IMAGE / 2;
                    let stage = arena.region.va + TABLE_BYTES + STACK_BYTES + half;
                    // SAFETY: map_receive checked the first instance fits
                    // the lower half. Both earlier thread roots are retired.
                    let dest =
                        unsafe { core::slice::from_raw_parts_mut(stage as *mut u8, half as usize) };
                    let peer = manifest.load(
                        module.id,
                        file(boot, module)?,
                        boot.machine(),
                        CODE + half,
                        dest,
                    )?;
                    let sender = Image {
                        entry: image.entry,
                        name: image.name,
                        segments: image.segments.clone(),
                    };
                    crate::carrier::direct::run(
                        boot,
                        Memory {
                            bytes: TABLE_BYTES,
                            ..arena.region
                        },
                        arena.low,
                        ram,
                        sender,
                        peer,
                    )
                    .map_err(|_| "native dispatch")?;
                }
                arena.execute(boot, image, &mut retired)
            });
            // Both failure and success release the staged image, stack and tables.
            arena.clear();
            let name = result?;
            if let Some(last) = retired.as_ref() {
                arena.verify_clear()?;
                log(format_args!(
                    "GLENDA:GO_RETIRE generation={} tables={} scrubbed={}",
                    last.generation, last.table_bytes, arena.region.bytes
                ));
            }
            log(format_args!("GLENDA:UNLOAD {name}"));
        }
    }
    Ok(())
}
