#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]
#![forbid(unsafe_code)]

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    glenda_arch::report_panic(info)
}

#[cfg(not(target_os = "none"))]
fn main() {
    panic!("glenda-kernel requires a supported bare-metal target")
}
