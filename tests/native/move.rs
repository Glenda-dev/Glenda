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
    let result = exchange::run(&mut c, &boot);
    #[cfg(not(any(move_queued, move_claim)))]
    let result = result.and_then(|_| checkpoint(&mut c, boot.heap().1, boot.epoch()));
    c.exit(result.err().unwrap_or(0))
}

fn checkpoint(c: &mut Client, base: u64, epoch: u64) -> Result<(), u64> {
    let mut stamp = epoch;
    descend(c, base, &mut stamp, 12)?;
    if stamp != epoch ^ 0x55aa {
        return Err(38);
    }
    Ok(())
}

#[inline(never)]
fn descend(c: &mut Client, base: u64, stamp: &mut u64, depth: u64) -> Result<(), u64> {
    let guard = [*stamp ^ depth; 64];
    let alias = core::hint::black_box(&guard);
    if depth != 0 {
        descend(c, base, stamp, depth - 1)?;
    } else {
        // SAFETY: startup reserves this binding VA on both machines.
        // The final file close has been acknowledged before this point.
        if unsafe { c.checkpoint(0x28000) }.map_err(|_| 32u64)? != 2 {
            return Err(33);
        }
        *stamp ^= 0x55aa;
        let data = (base + 4096) as *mut u8;
        for i in 0..65536 {
            // SAFETY: the exclusive 64 KiB heap slice is still registered.
            let v = unsafe { data.add(i).read_volatile() };
            if v != if i < 20480 { (i % 251) as u8 } else { 0xa5 } {
                return Err(34);
            }
        }
        // SAFETY: write and read back the same exclusive heap slice.
        unsafe {
            let previous = data.cast::<u64>().read_volatile();
            data.cast::<u64>().write_volatile(*stamp);
            if data.cast::<u64>().read_volatile() != *stamp {
                return Err(35);
            }
            data.cast::<u64>().write_volatile(previous);
        }
        c.clock().map_err(|_| 36u64)?;
    }
    if alias.iter().any(|&x| x != (*stamp ^ depth ^ 0x55aa)) {
        return Err(37);
    }
    Ok(())
}
