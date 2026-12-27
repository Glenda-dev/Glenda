//! Firmware entry and handoff for the Glenda system image.
#![cfg_attr(any(target_os = "uefi", target_os = "none"), no_std, no_main)]

#[cfg(any(target_os = "uefi", target_os = "none"))]
mod firmware;
#[cfg(any(target_os = "uefi", target_os = "none"))]
mod fw_cfg;
#[cfg(any(target_os = "uefi", target_os = "none"))]
mod serial;

#[cfg(any(target_os = "uefi", target_os = "none"))]
mod arch;

#[cfg(any(target_os = "uefi", target_os = "none"))]
mod uefi;

#[cfg(any(target_os = "uefi", target_os = "none"))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    firmware::halt("loader panic")
}

#[cfg(not(any(target_os = "uefi", target_os = "none")))]
fn main() {
    eprintln!("Glenda requires a target firmware build.");
    std::process::exit(3);
}
