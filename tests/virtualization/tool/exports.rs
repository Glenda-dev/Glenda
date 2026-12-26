//! No ambient manager handle. Each image starts with one independently
//! issued protocol and an application-local heap selector.
use super::*;
const ACCESS: &[u8] = b"glenda.chimera.Access@1.0.0";
const FILE: &[u8] = b"glenda.fs.FileSystem@1.0.0";
const AGENT: &[u8] = b"glenda.chimera.Agent@1.0.0";

fn request(c: &mut Client, method: u32, packet: &[u8]) -> Result<Reply, Error> {
    // SAFETY: attachment bounds below are inside the fresh GNA1 heap.
    unsafe { c.request(method, packet) }
}
fn words(packet: &mut [u8], values: &[u64]) {
    for (dst, v) in packet.chunks_exact_mut(8).zip(values) {
        dst.copy_from_slice(&v.to_le_bytes())
    }
}
fn attachment(packet: &mut [u8], n: u32, heap: u64, offset: u64) {
    packet[..4].copy_from_slice(&n.to_le_bytes());
    words(&mut packet[4..], &[heap, offset]);
}
pub(super) fn run(c: &mut Client, b: &Boot<'_>) -> Result<(), u64> {
    let e = b.epoch();
    let (heap, base, size) = b.heap();
    if size < 4096 {
        return Err(61);
    }
    // SAFETY: the Native client is single-threaded. Keep the owned heap
    // unmoved and refrain from borrowing the region across requests.
    let write =
        |v: &[u8]| unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), base as *mut u8, v.len()) };
    let read = |off: usize, v: &[u8]| unsafe {
        core::slice::from_raw_parts((base as usize + off) as *const u8, v.len()) == v
    };
    match (
        b.handle(b"tunnel", ACCESS),
        b.handle(b"lookup", FILE),
        b.handle(b"execute", AGENT),
    ) {
        (Ok(h), Err(_), Err(_)) => {
            if !matches!(call(c, 1, &[h, e, 1]), Err(Error::Business(2)))
                || !matches!(call(c, 2, &[h, e, 2, 5]), Err(Error::Business(2)))
            {
                return Err(62);
            }
            let s = call(c, 2, &[h, e, 3, 4]).map_err(|_| 63u64)?.value;
            if s == 0 || call(c, 2, &[h, e, 3, 4]).map_err(|_| 64u64)?.value != s {
                return Err(65);
            }
            let v = b"\0KHR1\xffNative transparent echo";
            write(v);
            let mut r = [0; 28];
            words(&mut r, &[s]);
            attachment(&mut r[8..], v.len() as u32, heap, 0);
            if request(c, 2, &r).map_err(|_| 66u64)?.value != v.len() as u64 {
                return Err(67);
            }
            call(c, 3, &[s]).map_err(|_| 68u64)?;
            if !matches!(request(c, 2, &r), Err(Error::Business(7))) {
                return Err(69);
            }
            attachment(&mut r[8..], 64, heap, 128);
            if request(c, 1, &r).map_err(|_| 70u64)?.value != v.len() as u64 || !read(128, v) {
                return Err(71);
            }
            call(c, 4, &[s]).map_err(|_| 72u64)?;
            call(c, 3, &[h]).map_err(|_| 73u64)?;
        }
        (Err(_), Ok(h), Err(_)) => {
            let mut open = [0; 44];
            words(&mut open, &[h, e, 1]);
            attachment(&mut open[24..], 5, heap, 0);
            write(b"/motd");
            let f = request(c, 1, &open).map_err(|_| 74u64)?.value;
            if f == 0 || request(c, 1, &open).map_err(|_| 75u64)?.value != f {
                return Err(76);
            }
            write(b"/else");
            if !matches!(request(c, 1, &open), Err(Error::Business(8))) {
                return Err(77);
            }
            if !matches!(call(c, 3, &[f]), Err(Error::Business(2))) {
                return Err(78);
            }
            let mut r = [0; 36];
            words(&mut r, &[f, 0]);
            attachment(&mut r[16..], 64, heap, 128);
            if request(c, 1, &r).map_err(|_| 79u64)?.value != 19
                || !read(128, b"KHI read-only file\n")
            {
                return Err(80);
            }
            call(c, 2, &[f]).map_err(|_| 81u64)?;
            if !matches!(request(c, 1, &r), Err(Error::Business(7))) {
                return Err(82);
            }
        }
        (Err(_), Err(_), Ok(h)) => {
            let mut r = [0; 60];
            words(&mut r, &[h, 2, 1]);
            attachment(&mut r[20..], 15, heap, 0);
            attachment(&mut r[40..], 64, heap, 128);
            write(b"\x01\0\0\0\x07\0\0\0version");
            if !matches!(request(c, 1, &r), Err(Error::Business(2))) {
                return Err(83);
            }
            r[8] = 1;
            let a = request(c, 1, &r).map_err(|_| 84u64)?;
            if field(&a, 0) != 0 || field(&a, 1) != 20 || !read(128, b"KHI guest program 1\n") {
                return Err(85);
            }
            call(c, 2, &[h]).map_err(|_| 86u64)?;
        }
        _ => return Err(87),
    }
    Ok(())
}
