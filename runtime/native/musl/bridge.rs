//! Private C ABI bridge linked only into Glenda's shared libc.
#![no_std]
use glenda_native::{Boot, Client, Error};

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn __g_handle(
    base: usize,
    len: usize,
    name: usize,
    n: usize,
    protocol: usize,
    m: usize,
) -> u64 {
    // SAFETY: platform.c supplies a launcher-mapped immutable snapshot and
    // two string constants whose sizes exclude the trailing NUL.
    unsafe {
        Boot::parse(core::slice::from_raw_parts(base as _, len))
            .and_then(|b| {
                b.handle(
                    core::slice::from_raw_parts(name as _, n),
                    core::slice::from_raw_parts(protocol as _, m),
                )
            })
            .unwrap_or(0)
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn __g_monotonic(proxy: u64, rx: usize) -> i64 {
    // SAFETY: the adapter supplies the current thread's GUB1 binding.
    unsafe { Client::attach(proxy, rx) }
        .and_then(|c| c.clock())
        .ok()
        .and_then(|ns| i64::try_from(ns).ok())
        .unwrap_or(-1)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn __g_request(
    proxy: u64,
    rx: usize,
    method: u32,
    bytes: usize,
    len: usize,
    out: *mut u8,
    size: usize,
) -> i64 {
    // SAFETY: only the calling thread accesses its GUB1 windows. platform.c
    // retains the complete stack request and any output storage during Invoke.
    let Ok(mut client) = (unsafe { Client::attach(proxy, rx) }) else {
        return -116;
    };
    // SAFETY: the synchronous platform adapter owns all referenced buffers.
    match unsafe { client.request(method, core::slice::from_raw_parts(bytes as _, len)) } {
        Ok(reply) if reply.length == size => {
            if size > 0 {
                // SAFETY: size matches the returned struct and the caller's allocation.
                unsafe { core::ptr::copy_nonoverlapping(reply.data.as_ptr(), out, size) }
            }
            reply.value as i64
        }
        Err(Error::Business(code)) if (1..=133).contains(&code) => -code,
        Err(Error::NotSubmitted(-11)) => -11,
        Err(Error::InFlight(_)) | Err(Error::Malformed) => client.exit(125),
        _ => -5,
    }
}

// The only resumable PC in the DSO is the return instruction in safepoint.S.
// A continuation gets a new Client from the local GUB1 page. The C caller
// separately checks the user thread pointer and reloads the proxy on entry.
#[unsafe(no_mangle)]
unsafe extern "C" fn __g_checkpoint(page: usize, tid: u64) -> i32 {
    if page == 0 || page & 4095 != 0 || tid == 0 {
        return -1;
    }
    // SAFETY: the loader maintains a dedicated, read-only page at this VA.
    let binding = unsafe { (page as *const [u64; 8]).read_volatile() };
    if binding[0] != u64::from_le_bytes(*b"GUB1\x01\0\0\0") || binding[1] != 64 || binding[2] != tid
    {
        return -1;
    }
    // SAFETY: no producer, consumer or active local wait is held at this gate.
    let Ok(mut client) = (unsafe { Client::attach(binding[4], binding[5] as usize) }) else {
        return -1;
    };
    // SAFETY: the execution provider installs the local GUB1 and fresh
    // windows before any saved thread can run on the destination.
    if unsafe { client.checkpoint(page) }.is_err() {
        return -1;
    }
    0
}
