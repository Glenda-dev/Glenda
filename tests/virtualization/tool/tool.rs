#![no_std]
#![no_main]

use glenda_native::{Boot, Client, Error, Reply};

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop()
    }
}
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
    let status = run(&mut c, &boot).err().unwrap_or(0);
    c.exit(status)
}

fn call(c: &mut Client, op: u32, args: &[u64]) -> Result<Reply, Error> {
    let mut buf = [0; 64];
    for (part, v) in buf.chunks_exact_mut(8).zip(args) {
        part.copy_from_slice(&v.to_le_bytes())
    }
    // SAFETY: all requests here contain scalar inputs only.
    unsafe { c.request(op, &buf[..args.len() * 8]) }
}
fn field(r: &Reply, i: usize) -> u64 {
    u64::from_le_bytes(r.data[i * 8..i * 8 + 8].try_into().unwrap())
}
fn run(c: &mut Client, b: &Boot<'_>) -> Result<(), u64> {
    let m = b
        .handle(b"manager", b"glenda.chimera.Manager@1.0.0")
        .map_err(|_| 3u64)?;
    let a = b.handle(b"terminal", b"glenda.chimera.Access@1.0.0").ok();
    let e = b.epoch();
    let plan = call(c, 1, &[m, 7]).map_err(|_| 4u64)?;
    if plan.length != 48 || field(&plan, 0) != 7 || field(&plan, 4) != 512 << 20 {
        return Err(5);
    }
    let op = if a.is_some() { 3 } else { 4 };
    let grant = [m, e, 1, 7, 3];
    let g = call(c, op, &grant).map_err(|_| 6u64)?;
    if g.length != 0 || g.value == 0 || call(c, op, &grant).map_err(|_| 7u64)?.value != g.value {
        return Err(8);
    }
    let h = g.value;
    let info = call(c, 1, &[h]).map_err(|_| 9u64)?;
    let seq = if a.is_some() { 3 } else { 1 };
    if info.length != 48
        || field(&info, 0) != 7
        || field(&info, 1) != 3
        || field(&info, 2) != seq
        || field(&info, 3) != seq
    {
        return Err(10);
    }
    let start = [h, e, 2, seq];
    if let Some(a) = a {
        if !matches!(call(c, 2, &start), Err(Error::Business(2)))
            || !matches!(call(c, 4, &[m, e, 3, 7, 3]), Err(Error::Business(2)))
            || !matches!(call(c, 2, &[a, e, 4, 1]), Err(Error::Business(2)))
        {
            return Err(11);
        }
        let stream = call(c, 1, &[a, e, 5]).map_err(|_| 12u64)?.value;
        let (heap, base, size) = b.heap();
        if size < 4096 {
            return Err(13);
        }
        let mut read = [0; 28];
        read[..8].copy_from_slice(&stream.to_le_bytes());
        read[8..12].copy_from_slice(&4096u32.to_le_bytes());
        read[12..20].copy_from_slice(&heap.to_le_bytes());
        // SAFETY: fresh initial heap, exclusive until the receipt, no concurrent producer.
        let n = unsafe { c.request(1, &read) }.map_err(|_| 14u64)?.value as usize;
        if n == 0 || n > 4096 {
            return Err(15);
        }
        // SAFETY: the receipt authenticated the exact initialized prefix.
        let bytes = unsafe { core::slice::from_raw_parts(base as *const u8, n) };
        if ![
            b"KHB1 Accept console online".as_slice(),
            b"Linux version 6.18",
        ]
        .iter()
        .any(|p| bytes.windows(p.len()).any(|w| w == *p))
        {
            return Err(16);
        }
        call(c, 4, &[stream]).map_err(|_| 17u64)?;
        call(c, 3, &[a]).map_err(|_| 18u64)?;
    } else {
        for _ in 0..2 {
            if call(c, 2, &start).map_err(|_| 19u64)?.value != 2 {
                return Err(20);
            }
        }
        let status = call(c, 1, &[h]).map_err(|_| 21u64)?;
        if field(&status, 2) != 2 || field(&status, 3) != 2 {
            return Err(22);
        }
    }
    call(c, 7, &[h]).map_err(|_| 23u64)?;
    if !matches!(call(c, op, &grant), Err(Error::Business(7))) {
        return Err(24);
    }
    call(c, 5, &[m]).map_err(|_| 25u64)?;
    Ok(())
}
