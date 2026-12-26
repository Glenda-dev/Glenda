use core::arch::naked_asm;
#[cfg(not(target_arch = "x86_64"))]
use core::ptr;
#[cfg(target_arch = "loongarch64")]
use glenda_loader::la_efi as r_efi;
use r_efi::efi;

fn serial(msg: &str) {
    for byte in msg.bytes() {
        // SAFETY: QEMU virt exposes an identity-mapped 16550 or PL011 before
        // the final switch. No service thread or driver owns the UART yet.
        unsafe {
            #[cfg(target_arch = "x86_64")]
            core::arch::asm!("out dx, al", in("dx") 0x3f8u16, in("al") byte,options(nomem,nostack,preserves_flags));
            #[cfg(any(target_arch = "loongarch64", target_arch = "riscv64"))]
            {
                let port = arch::ISA.uart() as usize;
                while ptr::read_volatile((port + 5) as *const u8) & 0x20 == 0 {
                    core::hint::spin_loop();
                }
                ptr::write_volatile(port as *mut u8, byte);
            }
            #[cfg(target_arch = "aarch64")]
            {
                while ptr::read_volatile(0x0900_0018 as *const u32) & 0x20 != 0 {
                    core::hint::spin_loop();
                }
                ptr::write_volatile(0x0900_0000 as *mut u32, u32::from(byte));
            }
        }
    }
}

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
    serial("Glenda UEFI: loading boot.index\r\n");
    // SAFETY: Firmware calls this function with the live application handle
    // and system table. The boot CPU is the sole caller until the handoff.
    let system = unsafe { system.as_ref() }.unwrap_or_else(|| halt("missing EFI system table"));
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
    let bytes = boot.read(index.kernel, 1 << 30)?;
    index.check_kernel(bytes)?;
    let kernel = Image::parse(bytes, arch::ISA.machine())?;
    let destination = boot.allocate(kernel.size)?;
    kernel.load(destination)?;
    let image_pa = destination.as_ptr() as u64;
    arch::sync(destination);
    serial("Glenda UEFI: loaded ELF64\r\n");

    let (id, hz, pa_bits) = arch::cpu(boot.services)?;
    let nonce = boot.nonce()?;
    // SAFETY: Use the firmware DTB before boot-service exit only. The kernel
    // receives a page-isolated copy in the reserved read-only region.
    #[cfg(not(any(target_arch = "x86_64", target_arch = "loongarch64")))]
    let dtb = unsafe { Boot::dtb(system)? };
    #[cfg(not(any(target_arch = "x86_64", target_arch = "loongarch64")))]
    let platform =
        glenda_loader::platform::Platform::discover(arch::ISA, id, dtb, hz, pa_bits, nonce)?;
    #[cfg(any(target_arch = "x86_64", target_arch = "loongarch64"))]
    let (platform, dtb) = arch::platform(boot.services, system, id, hz, pa_bits, nonce)?;
    let mut command_line = [0; glenda_boot_options::MAX + 1];
    let mut len = crate::fw_cfg::command_line(&mut command_line)?;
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
    for module in &index.modules {
        let data = boot.read(module.file, record.remaining_module_bytes())?;
        module.check(data, arch::ISA.machine())?;
        record.attach(module.id, module.name, data)?;
        arch::sync(data);
    }
    serial("Glenda UEFI: verified boot payloads\r\n");
    paging::build(
        arch::ISA,
        record.header.root_pa,
        &mut tail[..TABLE_BYTES],
        record.mappings(),
    )?;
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
            pa_bits as u64,
        )
    }
}
