//! Firmware diagnostics before discovery, direct polled serial thereafter.
use core::{
    ptr,
    sync::atomic::{AtomicPtr, Ordering},
};
use glenda_boot_options::hardware::Console;
#[cfg(target_arch = "loongarch64")]
use glenda_loader::la_efi::efi;
use glenda_serial::Port;
#[cfg(not(target_arch = "loongarch64"))]
use r_efi::efi;

static SYSTEM: AtomicPtr<efi::SystemTable> = AtomicPtr::new(ptr::null_mut());
static PORT: Port = Port::new();

pub(crate) fn early(system: &efi::SystemTable) {
    SYSTEM.store(ptr::from_ref(system).cast_mut(), Ordering::Release);
}

pub(crate) fn install(console: Console) -> Result<(), &'static str> {
    // SAFETY: The loader owns the discovered console and still uses EFI's
    // identity map. Successful installation precedes ExitBootServices.
    unsafe { PORT.install(console, console.address)? }
    SYSTEM.store(ptr::null_mut(), Ordering::Release);
    Ok(())
}
pub(crate) fn write(msg: &str) {
    let system = SYSTEM.load(Ordering::Acquire);
    if system.is_null() {
        for byte in msg.bytes() {
            if !PORT.put(byte) {
                break;
            }
        }
        return;
    }
    // SAFETY: Calls are serialized on the boot CPU. early records the live
    // system table and install clears it before boot services are exited.
    unsafe {
        let out = (*system).con_out;
        if out.is_null() {
            return;
        }
        let mut buffer = [0u16; 128];
        let mut used = 0;
        for ch in msg.encode_utf16() {
            buffer[used] = if ch == 0 { 0xfffd } else { ch };
            used += 1;
            if used == buffer.len() - 1 {
                buffer[used] = 0;
                if ((*out).output_string)(out, buffer.as_mut_ptr()).is_error() {
                    return;
                }
                used = 0;
            }
        }
        if used != 0 {
            buffer[used] = 0;
            let _ = ((*out).output_string)(out, buffer.as_mut_ptr());
        }
    }
}
