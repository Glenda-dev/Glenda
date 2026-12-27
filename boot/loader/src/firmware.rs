use core::arch::naked_asm;
#[cfg(target_arch = "loongarch64")]
use glenda_loader::la_efi as r_efi;
use r_efi::efi;

use crate::serial::write as serial;

pub fn halt(message: &str) -> ! {
    serial("Glenda UEFI failed: ");
    serial(message);
    serial("\r\n");
    loop {
        core::hint::spin_loop();
    }
}

use crate::{arch, uefi::Boot};
use glenda_loader::{
    PAGE, Result,
    image::Image,
    index::{INDEX_FILE, INDEX_LIMIT, Index},
    memory::{INFO_BYTES, Layout, Record, TABLE_BYTES},
    paging,
};

#[unsafe(no_mangle)]
unsafe extern "efiapi" fn efi_main(
    image: efi::Handle,
    system: *mut efi::SystemTable,
) -> efi::Status {
    // SAFETY: Firmware calls this function with the live application handle
    // and system table. The boot CPU is the sole caller until the handoff.
    let system = unsafe { system.as_ref() }.unwrap_or_else(|| halt("missing EFI system table"));
    crate::serial::early(system);
    serial("Glenda UEFI: loading boot.index\r\n");
    let boot = unsafe { Boot::start(image, system) }.unwrap_or_else(|e| halt(e));

    // Some firmware stacks are smaller than the bounded parser's temporary
    // storage. Reserve our own before decoding any untrusted boot files.
    let stack = boot.allocate(512 << 10).unwrap_or_else(|e| halt(e));
    // SAFETY: The fresh stack grows down from a page boundary. The first two
    // arguments stay live on the firmware stack until resume takes ownership.
    unsafe {
        switch_stack(
            &mut Some(boot),
            system,
            stack.as_mut_ptr_range().end,
            resume,
        )
    }
}

#[unsafe(naked)]
unsafe extern "C" fn switch_stack(
    _boot: &mut Option<Boot<'_>>,
    _system: &efi::SystemTable,
    _top: *mut u8,
    _next: extern "C" fn(&mut Option<Boot<'_>>, &efi::SystemTable) -> !,
) -> ! {
    #[cfg(target_arch = "x86_64")]
    naked_asm!("mov rsp, r8", "sub rsp, 32", "call r9", "ud2");
    #[cfg(target_arch = "riscv64")]
    naked_asm!("mv sp, a2", "jr a3");
    #[cfg(target_arch = "loongarch64")]
    naked_asm!("move $sp, $a2", "jr $a3");
    #[cfg(target_arch = "aarch64")]
    naked_asm!("mov sp, x2", "br x3");
}

extern "C" fn resume(boot: &mut Option<Boot<'_>>, system: &efi::SystemTable) -> ! {
    let boot = boot.take().unwrap_or_else(|| halt("boot handle consumed"));
    match load(boot, system) {
        Err(message) => halt(message),
        Ok(never) => match never {},
    }
}

fn load(boot: Boot<'_>, system: &efi::SystemTable) -> Result<core::convert::Infallible> {
    let manifest = boot.read(INDEX_FILE, INDEX_LIMIT)?;
    let index = Index::parse(manifest)?;
    use glenda_module::assembly::chimera::deployment;
    let vm=deployment::candidate(manifest);
    let rescue=index.binary() && manifest.len()!=64 && !vm;
    let mut approved_vm=None;
    let approval=if index.binary(){
        use glenda_module::assembly::minimal;
        let sig=boot.read(minimal::APPROVAL_FILE,if vm{96}else{64})?;
        let authority=option_env!("GLENDA_MODULE_PUBLIC").ok_or("missing GMI1 authority")?;
        if vm{
            approved_vm=Some(deployment::verify(manifest,sig,arch::ISA.machine(),authority)?);
        }else if rescue {
            glenda_module::assembly::rescue::verify(manifest,sig,arch::ISA.machine(),authority)?;
        }else{
            minimal::verify(manifest,sig,arch::ISA.machine(),authority)?;
        }
        Some(sig)
    }else{None};
    let bytes = boot.read(index.kernel, 1 << 30)?;
    index.check_kernel(bytes)?;
    index.check_product(bytes,arch::ISA.machine())?;
    let vhe=if let Some(i)=&approved_vm{deployment::personality(i)?.needs_vhe()}
        else {index.product.as_ref().is_some_and(|p|p.needs_vhe())};
    #[cfg(target_arch="aarch64")]
    if vhe {
        arch::require_vhe()?;
        serial("Glenda UEFI: retaining EL2 for the VHE host\r\n");
    }
    let kernel = Image::parse(bytes, arch::ISA.machine())?;
    let destination = boot.allocate(kernel.size)?;
    kernel.load(destination)?;
    let image_pa = destination.as_ptr() as u64;
    arch::sync(destination);
    serial("Glenda UEFI: loaded ELF64\r\n");

    let (id, hz, pa_bits) = arch::cpu(boot.services)?;
    let nonce = boot.nonce()?;
    // Legacy assembly explicitly names the installed drivers. The closed
    // minimal, rescue and VM products grant no physical data devices.
    let mut allowed = 0u8;
    for module in &index.modules {
        if let Some(driver) = glenda_module::resident::DRIVERS.iter().find(|d| d.name == module.name)
            && let Some(slot) = glenda_boot_options::hardware::IDS.iter().position(|&id| id == driver.id)
        {
            allowed |= 1 << slot;
        }
    }
    if !index.binary() && (index.product.as_ref().is_some_and(|p|p.rootfs.is_some()) || !index.native_users()) {
        allowed |= 4;
    }
    // SAFETY: Use the firmware DTB before boot-service exit only. The kernel
    // receives a page-isolated copy in the reserved read-only region.
    #[cfg(not(any(target_arch = "x86_64", target_arch = "loongarch64")))]
    let dtb = unsafe { Boot::dtb(system)? };
    #[cfg(not(any(target_arch = "x86_64", target_arch = "loongarch64")))]
    let mut platform =
        glenda_loader::platform::Platform::discover_with_pci(arch::ISA, id, dtb, hz, pa_bits, nonce, allowed,
            |address|{
                let ptr=address as *const u32;
                // SAFETY: This callback sees only aligned, active firmware
                // VirtIO nodes after parent-bus range and extent validation.
                Ok(unsafe{[ptr.read_volatile(),ptr.add(1).read_volatile(),ptr.add(2).read_volatile()]})
            }, |ecam| crate::uefi::pci::discover(boot.services, ecam, allowed, boot.image))?;
    #[cfg(any(target_arch = "x86_64", target_arch = "loongarch64"))]
    let (mut platform, dtb, choice) = arch::platform(boot.services, system, id, hz, pa_bits, nonce, allowed, boot.image)?;
    #[cfg(not(any(target_arch = "x86_64", target_arch = "loongarch64")))]
    let choice = crate::uefi::pci::BlockChoice::default();
    crate::serial::install(platform.hardware.console)?;
    platform.hardware.epoch_ns=crate::uefi::wall_time(system).unwrap_or_default();
    let mut command_line = [0; glenda_boot_options::MAX + 1];
    let mut len = crate::fw_cfg::command_line(platform.fw_cfg,&mut command_line)?;
    if len == 0 {
        len = boot.load_options(&mut command_line)?;
    }
    let layout = Layout::new(&platform, dtb.len() as u64)?;
    let area = boot.allocate(layout.bytes)?;
    let offset = layout.dtb_offset as usize;
    area[offset..offset + dtb.len()].copy_from_slice(dtb);

    let (info, tail) = area.split_at_mut(INFO_BYTES);
    let mut record = Record::new(
        info,
        &layout,
        &platform,
        &kernel,
        image_pa,
        dtb.len() as u64,
        arch::enter as *const () as u64 & !(PAGE - 1),
    )?;
    if vhe {
        if index.revision() != 10 {
            return Err("VM1 needs revision 10");
        }
        record.require_vm1()?;
    }
    if vm || rescue || index.product.as_ref().is_some_and(|p| p.needs_ro()) {
        if index.revision() != 10 || arch::ISA.machine() != 183 {
            return Err("unsupported trusted segment configuration");
        }
        record.require_trusted_ro();
    }
    record.command_line(&command_line[..len])?;
    #[cfg(target_arch = "x86_64")]
    if platform.cpus.len() > 1 {
        let ap = boot.allocate_below(8192, 0x9ffff)?;
        record.ap_startup(ap.as_ptr() as u64)?;
    }
    if index.native_users() {
        record.offer_native_call();
    }
    record.attach(1, INDEX_FILE, manifest)?;
    arch::sync(manifest);
    if let Some(sig)=approval{
        if let Some(i)=&approved_vm{
            for (m,file) in i.modules().zip(deployment::FILES){
                let data=boot.read(file,record.remaining_module_bytes())?;
                deployment::delivery(i,m.id,data)?;
                record.attach(m.id,m.contract.name,data)?;
                arch::sync(data);
            }
        }else if rescue{
            use glenda_module::assembly::rescue;
            let verified=rescue::parse(manifest)?;
            for (m,file) in verified.modules().zip(rescue::FILES){
                let data=boot.read(file,record.remaining_module_bytes())?;
                rescue::select(&verified,m.id,data,arch::ISA.machine())?;
                record.attach(m.id,m.contract.name,data)?;
                arch::sync(data);
            }
        }
        record.attach_approval(sig)?;
        arch::sync(sig);
        if vm {
            let data=boot.read("root.cpio",record.remaining_module_bytes())?;
            deployment::root(data,sig)?;
            record.attach_root(data)?;
            arch::sync(data);
        }
        serial(if vm {"Glenda UEFI: GMI1 Chimera approved\r\n"}else if rescue {"Glenda UEFI: GMI1 rescue approved\r\n"}else{"Glenda UEFI: GMI1 minimal approved\r\n"});
    }
    for module in &index.modules {
        let data = boot.read(module.file, record.remaining_module_bytes())?;
        module.check(data, arch::ISA.machine())?;
        record.attach(module.id, module.name, data)?;
        arch::sync(data);
    }
    if let Some(p)=&index.product && p.rootfs.is_some() {
        let data=boot.read("root.cpio",record.remaining_module_bytes())?;
        p.check_root(data)?;
        let persona=p.personality=="linux-fabric";
        if index.native_users() || persona{
            use glenda_module::{Approval,assembly::fabric::Profile,product::{Root,Personality}};
            let root=Root::parse(data)?;
            if persona || root.get(glenda_module::assembly::fabric::PATH).is_ok(){
                let trusted=Approval::verify(manifest,index.modules.len(),option_env!("GLENDA_MODULE_PUBLIC").ok_or("fabric authority")?)?;
                let product=trusted.product().ok_or("fabric product")?;
                if product.personality!=(if persona{Personality::LinuxFabric}else{Personality::Native}){return Err("fabric product role");}
                let profile=Profile::read(product.root(data)?)?.ok_or("fabric configuration")?;
                crate::uefi::fabric::discover(boot.services,&mut record,profile)?;
                if profile.app.is_some(){
                    record.require_trusted_ro();
                    record.require_shared();
                }
                serial("Glenda UEFI: verified ivshmem-plain Deferred BAR2\r\n");
            }
        }
        record.attach_root(data)?;
        arch::sync(data);
    }
    serial("Glenda UEFI: verified boot payloads\r\n");
    paging::build(
        arch::ISA,
        record.header.root_pa,
        &mut tail[..TABLE_BYTES],
        record.mappings(),
    )?;
    if platform.hardware.devices.iter().flatten().any(|d| d.transport == glenda_boot_options::hardware::PCI) {
        crate::uefi::pci::activate(boot.services, &platform.hardware, boot.image, &choice)?;
    }
    if let Some(reason) = choice.reason {
        serial("GLENDA:BLK_MSIX policy=prefer grant=");
        serial(if platform.hardware.block_msix.is_some() { "1" } else { "0" });
        serial(" reason=");
        serial(reason);
        serial("\r\n");
    }
    serial("Glenda UEFI: exiting boot services\r\n");
    let map = boot.exit()?;
    record.finish(map)?;
    let header = *record.header;
    arch::sync(area);

    serial("Glenda UEFI: entering kernel\r\n");
    // SAFETY: enter and its local vectors are mapped at their current
    // identity addresses. All arguments and the fresh stack are accessible
    // through the new root. No firmware references remain live.
    unsafe {
        arch::enter(
            header.self_va,
            u64::from(header.total),
            0x3149_4247,
            header.boot_cpu,
            header.root_pa,
            layout.boot_stack_top(),
            header.entry_va,
            pa_bits as u64 | (u64::from(vhe)<<63),
        )
    }
}
