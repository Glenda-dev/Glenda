use glenda_native::{Boot, Client, Error, Reply};
const LEN: usize = 65536;
const SHORT: usize = 20480;
const BASE: u64 = 4096;
const PORT: &[u8] = b"glenda.event.Port@1.0.0";
fn request(client: &mut Client, method: u32, w: &[u64]) -> Result<Reply, Error> {
    // SAFETY: targets are little-endian and the synchronous request borrows
    // initialized words. Attached ranges are reserved by the single caller.
    unsafe {
        client.request(
            method,
            core::slice::from_raw_parts(w.as_ptr().cast(), w.len() * 8),
        )
    }
}
fn take(r: Result<Reply, Error>, epoch: u64, again: bool) -> Option<u64> {
    let r = r.ok()?;
    if r.value != 0 || r.length != 64 {
        return None;
    }
    let at = |i: usize| u64::from_le_bytes(r.data[8 * i..8 * i + 8].try_into().unwrap());
    let id = at(0);
    if id == 0
        || at(1) != 1
        || at(2) != epoch
        || at(3) != 2
        || at(4) != 0
        || at(5) != (1 | (u64::from(again) << 16))
        || at(6) != SHORT as u64
        || at(7) != 0
    {
        return None;
    }
    Some(id)
}
fn empty(r: Result<Reply, Error>) -> bool {
    matches!(
        r,
        Ok(Reply {
            value: 0,
            length: 0,
            ..
        })
    )
}
pub fn run(c: &mut Client, boot: &Boot<'_>) -> Result<(), u64> {
    let fs = boot
        .handle(b"remote", b"glenda.io.AsyncFileSystem@1.0.0")
        .map_err(|_| 11u64)?;
    let port = boot.handle(b"results", PORT).map_err(|_| 12u64)?;
    let backup = boot.handle(b"backup", PORT).map_err(|_| 13u64)?;
    let epoch = boot.epoch();
    let (heap, base, n) = boot.heap();
    if port == backup || n < BASE + LEN as u64 || base.checked_add(n).is_none() {
        return Err(14);
    }
    let mut open = [0u8; 44];
    open[..8].copy_from_slice(&fs.to_le_bytes());
    open[8..16].copy_from_slice(&epoch.to_le_bytes());
    open[16..24].copy_from_slice(&1u64.to_le_bytes());
    open[24..28].copy_from_slice(&6u32.to_le_bytes());
    open[28..36].copy_from_slice(&heap.to_le_bytes());
    // SAFETY: these disjoint ranges are within the launcher's exclusive heap.
    unsafe {
        core::ptr::copy_nonoverlapping(b"/input".as_ptr(), base as *mut u8, 6);
        core::ptr::write_bytes((base + BASE) as *mut u8, 0xa5, LEN);
    }
    // SAFETY: the path remains immutable until the synchronous reply.
    let file = unsafe { c.request(1, &open) }.map_err(|_| 15u64)?;
    if file.value == 0 || file.length != 0 {
        return Err(16);
    }
    let read = [file.value, epoch, 2, heap, port, 0, BASE, LEN as u64];
    if !matches!(request(c, 1, &read), Err(Error::Kernel(-20))) {
        return Err(17);
    }
    // Query the original registration; never reissue the file operation.
    let mut ready = false;
    for _ in 0..256 {
        let phase = request(c, 7, &[port, epoch, 2]).map_err(|_| 18u64)?;
        if phase.length != 0 || !(1..=3).contains(&phase.value) {
            return Err(19);
        }
        if phase.value == 3 {
            ready = true;
            break;
        }
    }
    if !ready {
        return Err(20);
    }
    let first = [port, epoch, 3, 0, 0, 48];
    if !matches!(request(c, 1, &first), Err(Error::Kernel(-20))) {
        return Err(21);
    }
    let claim = take(request(c, 1, &first), epoch, false).ok_or(22u64)?;
    let mut second = read;
    second[2] = 4;
    if !matches!(request(c, 1, &second), Err(Error::Business(9))) {
        return Err(23);
    }
    if !matches!(request(c, 3, &[port, claim]), Err(Error::Business(-2))) {
        return Err(24);
    }
    #[cfg(any(move_claim, move_queued))]
    if !empty(request(c, 5, &[file.value, epoch, 7])) {
        return Err(31);
    }
    #[cfg(move_queued)]
    crate::checkpoint(c, base, epoch)?;
    let next = take(request(c, 1, &[backup, epoch, 5, 0, 0, 48]), epoch, true).ok_or(25u64)?;
    #[cfg(move_claim)]
    {
        crate::checkpoint(c, base, epoch)?;
        if take(request(c, 1, &[backup, epoch, 5, 0, 0, 48]), epoch, true) != Some(next) {
            return Err(39);
        }
    }
    if claim == next || !matches!(request(c, 3, &[port, claim]), Err(Error::Business(-2))) {
        return Err(26);
    }
    // SAFETY: the provider has surrendered the registered range. Volatile
    // loads check both the real returned prefix and every untouched tail byte.
    for i in 0..LEN {
        let b = unsafe { ((base + BASE) as *const u8).add(i).read_volatile() };
        if i < SHORT && b != (i % 251) as u8 {
            return Err(27);
        }
        if i >= SHORT && b != 0xa5 {
            return Err(28);
        }
    }
    for _ in 0..2 {
        if !empty(request(c, 3, &[backup, next])) {
            return Err(29);
        }
    }
    if !matches!(
        request(c, 1, &[backup, epoch, 6, 0, 0, 48]),
        Err(Error::Business(7))
    ) {
        return Err(30);
    }
    #[cfg(not(any(move_claim, move_queued)))]
    if !empty(request(c, 5, &[file.value, epoch, 7])) {
        return Err(31);
    }
    Ok(())
}
