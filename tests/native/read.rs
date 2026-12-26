#![no_std]
#![no_main]

use glenda_native::{Boot, Client};

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

#[unsafe(no_mangle)]
extern "C" fn glenda_main(args: &[usize; 4]) -> ! {
    let [base, len, proxy, rx] = *args;
    // SAFETY: entered directly by the launcher with this thread's fresh windows.
    let Ok(mut client) = (unsafe { Client::attach(proxy as u64, rx) }) else {
        panic!()
    };
    if base == 0
        || base & 7 != 0
        || !(64..=u32::MAX as usize).contains(&len)
        || base.checked_add(len).is_none()
    {
        client.exit(1)
    }
    // SAFETY: GNA1 is mapped immutable for the image lifetime by the launcher.
    let Ok(boot) = Boot::parse(unsafe { core::slice::from_raw_parts(base as _, len) }) else {
        client.exit(2)
    };
    if client.clock().is_err() {
        client.exit(3)
    }
    // SAFETY: no allocator or other heap user exists in this single-threaded app.
    let result = unsafe { client.read(&boot, b"input", 8192, 0, 4096) };
    if result != Ok(4096) {
        client.exit(4)
    }
    let (_, heap, _) = boot.heap();
    // SAFETY: the launcher mapped the heap and the whole prefix was returned.
    let bytes = unsafe { core::slice::from_raw_parts(heap as *const u8, 4096) };
    client.exit(if bytes[0] == 0x47 && bytes[4095] == 0x41 {
        0
    } else {
        5
    })
}
