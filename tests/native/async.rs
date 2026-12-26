#![no_std]
#![no_main]

use glenda_native::{Boot, Client};

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop()
    }
}
mod exchange;
#[unsafe(no_mangle)]
extern "C" fn glenda_main(args: &[usize; 4]) -> ! {
    let [base, len, proxy, rx] = *args;
    // SAFETY: entered directly by the launcher with a fresh GNA1 window.
    let Ok(mut c) = (unsafe { Client::attach(proxy as u64, rx) }) else {
        panic!()
    };
    if base == 0
        || base & 7 != 0
        || !(64..=u32::MAX as usize).contains(&len)
        || base.checked_add(len).is_none()
    {
        c.exit(1)
    }
    // SAFETY: the immutable boot block stays mapped until exit.
    let Ok(boot) = Boot::parse(unsafe { core::slice::from_raw_parts(base as _, len) }) else {
        c.exit(2)
    };
    let status = exchange::run(&mut c, &boot).err().unwrap_or(0);
    c.exit(status)
}
