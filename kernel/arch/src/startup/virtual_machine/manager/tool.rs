//! Signed, opt-in Native management clients. Both invocations own a
//! separate 0520 thread, private root, epoch, authority and proxy.
use super::*;
use glenda_core::{
    carrier::user_module::tool::{Answer, Native, Proxy},
    invoke::{DENIED, Request},
};
mod proxy;
type Core<T> = core::result::Result<T, i64>;
const BASE: u64 = 0x2000_0000;
struct Console {
    data: [u8; 4096],
    len: usize,
    cursor: usize,
}
static CONSOLE: Mutex<Console> = Mutex::new(Console {
    data: [0; 4096],
    len: 0,
    cursor: 0,
});
static OPEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub(in crate::startup::virtual_machine) fn capture(b: &[u8]) {
    if !OPEN.load(Ordering::Acquire) {
        return;
    }
    let mut t = CONSOLE.lock();
    let i = t.len;
    let n = (4096 - i).min(b.len());
    t.data[i..i + n].copy_from_slice(&b[..n]);
    t.len += n;
}
fn code(elf: &[u8]) -> Result<&[u8]> {
    if elf.len() < 120 || &elf[..7] != b"\x7fELF\x02\x01\x01" {
        return Err("tool ELF");
    }
    let q = |o: usize| u64::from_le_bytes(elf[o..o + 8].try_into().unwrap());
    let n = q(96);
    if q(16) != 0x1_00b7_0002
        || q(24) != BASE
        || q(32) != 64
        || q(48) != 0x0038_0040_0000_0000
        || elf[56..58] != [1, 0]
        || q(64) != 0x5_0000_0001
        || q(72) != 65536
        || q(80) != BASE
        || q(88) != BASE
        || !(4..=65536).contains(&n)
        || q(104) != n
        || q(112) != 65536
    {
        return Err("tool layout");
    }
    elf.get(65536..65536 + n as usize).ok_or("tool bounds")
}
fn names(gna: &mut [u8], roles: &[(&[u8], &[u8], u64)]) {
    let n = roles.len();
    gna[56..64].copy_from_slice(&(n as u64).to_le_bytes());
    let mut offset = 64 + n * 24;
    for (i, &(name, proto, h)) in roles.iter().enumerate() {
        let mut pos = 64 + i * 24;
        for s in [name, proto] {
            gna[pos..pos + 8]
                .copy_from_slice(&(offset as u64 | ((s.len() as u64) << 32)).to_le_bytes());
            gna[offset..offset + s.len()].copy_from_slice(s);
            offset += s.len() + 1;
            pos += 8;
        }
        gna[pos..pos + 8].copy_from_slice(&h.to_le_bytes());
    }
}
impl Manager {
    #[inline(never)]
    pub(in crate::startup::virtual_machine) fn tool(
        &mut self,
        boot: &BootInfo<'_>,
        elf: &[u8],
        pa: u64,
        tables: &mut Tables,
        role: u8,
    ) -> Result<()> {
        if self.seq != if role == 0 { 0 } else { 3 } {
            return Err("tool phase");
        }
        let (mapping, mut n) =
            Mapping::load(boot, elf, pa, tables, channels::enabled() && role != 0)?;
        let Mapping {
            direct, root, win, ..
        } = mapping;
        // SAFETY: all ranges are disjoint from the executable grant and stack;
        // the kernel accesses shared pages only while the sender is stopped.
        let page = |off, n| unsafe {
            core::slice::from_raw_parts_mut((direct + off) as *mut u8, n as usize)
        };
        let gna = page(GNA, PAGE);
        let rx = page(TX + win, win);
        let epoch = u64::from_le_bytes(gna[8..16].try_into().unwrap());
        let principal = n.principal();
        let mut p = Proxy::new(&n, role == 1).map_err(|_| "tool proxy")?;
        let mut b = proxy::Binding::new(self, principal, epoch, page(GNA + PAGE, PAGE));
        let label = match role {
            0 => {
                let m = b.initial(&mut p, 2).map_err(|_| "manager launch")?;
                let v = b.directory(&mut p).map_err(|_| "directory grant")?;
                names(
                    gna,
                    &[
                        (b"manager", b"glenda.chimera.Manager@1.0.0", m),
                        (b"view", b"glenda.chimera.View@1.0.0", v),
                    ],
                );
                "launch"
            }
            1 => {
                let m = b.initial(&mut p, 1).map_err(|_| "manager audit")?;
                names(gna, &[(b"manager", b"glenda.chimera.Manager@1.0.0", m)]);
                "audit"
            }
            2 => {
                let a = b.initial(&mut p, 6).map_err(|_| "terminal grant")?;
                names(gna, &[(b"terminal", b"glenda.chimera.Access@1.0.0", a)]);
                "terminal"
            }
            _ => return Err("tool identity"),
        };
        mapping.publish(tables, elf)?;
        let mut frame = Frame::new(0, 0);
        let tx = page(TX, win);
        n.serve(|s| {
            for d in 1..=64 {
                let initial = s.run(&INITIAL.lock(), root, d)?;
                run_user(&mut frame, initial, root, b.m.budget).map_err(|_| -44)?;
                let f = &frame.regs;
                s.save(d, frame.pc, f[31])?;
                let q = Request {
                    number: f[8],
                    handle: f[0],
                    method: f[1],
                    args: f[2..6].try_into().unwrap(),
                };
                let r = s.invoke(q, tx, rx, |owner, op, data| {
                    b.dispatch(&mut p, owner, op, data)
                })?;
                let Some(r) = r else { return Ok(()) };
                frame.regs[..3].copy_from_slice(&[r.0 as u64, r.1, r.2]);
            }
            Err(DENIED)
        })
        .map_err(|e| {
            log(format_args!(
                "GLENDA:TOOL error={e} method={:x} arg={} calls={}",
                frame.regs[1], frame.regs[2], b.count
            ));
            "tool invocation"
        })?;
        if !b.drained() || b.m.seq != if role == 0 { 2 } else { 3 } {
            return Err("tool unsettled");
        }
        mapping.close(n, tables, channels::enabled() && role != 2)?;
        if role == 0 {
            OPEN.store(true, Ordering::Release);
        }
        if role == 2 {
            OPEN.store(false, Ordering::Release);
            CONSOLE.lock().data.fill(0)
        }
        log(format_args!(
            "GLENDA:TOOL el=0 role={} principal={principal} b2={} d87={} replay={} denied={} console={} imports={} crossed={} retired=1 image={:x}",
            label,
            b.count,
            b.grants,
            b.replay,
            b.denied,
            b.bytes,
            p.imported().0,
            p.imported().1,
            Sha256::digest(elf)
        ));
        Ok(())
    }
}

mod exports;
struct Mapping {
    direct: u64,
    root: u64,
    win: u64,
    pa: u64,
    len: u64,
}
impl Mapping {
    #[inline(never)]
    fn load(
        boot: &BootInfo<'_>,
        elf: &[u8],
        pa: u64,
        tables: &mut Tables,
        reuse: bool,
    ) -> Result<(Self, Native)> {
        let image = code(elf)?;
        let root = tables.private_root()?;
        let win = boot.window_bytes();
        let direct = machine::DIRECT + pa;
        let len = (image.len() as u64).next_multiple_of(PAGE);
        if !reuse {
            // SAFETY: private, aligned, reserved RAM. No thread has its root yet.
            unsafe {
                core::ptr::write_bytes(direct as *mut u8, 0, (3 * BIG) as usize);
                core::ptr::copy_nonoverlapping(image.as_ptr(), direct as *mut u8, image.len())
            }
            machine::publish_code(direct, len);
        }
        let layout = Layout {
            root,
            base: BASE,
            physical: [pa, pa + BIG, pa + TX],
            code: len,
            ro: PAGE,
            data: PAGE,
            entry: BASE,
        };
        // SAFETY: all ranges are disjoint from the executable grant and stack;
        // the kernel accesses shared pages only while the sender is stopped.
        let page = |off, n| unsafe {
            core::slice::from_raw_parts_mut((direct + off) as *mut u8, n as usize)
        };
        let gna = page(GNA, PAGE);
        let rx = page(TX + win, win);
        let n = Native::register(&mut INITIAL.lock(), boot, layout, rx, gna)
            .map_err(|_| "tool register")?;

        Ok((
            Self {
                direct,
                root,
                win,
                pa,
                len,
            },
            n,
        ))
    }
    fn maps(&self) -> [(u64, u64, u32); 8] {
        let Self { len, win, .. } = *self;
        let maps = [
            (0, len, 5),
            (len, PAGE, 1),
            (len + PAGE, PAGE, 3),
            (STACK, STACK_LEN, 3),
            (GNA, PAGE, 1),
            (GNA + PAGE, PAGE, 3),
            (TX, win, 3),
            (TX + win, win, 1),
        ];

        maps
    }
    fn publish(&self, tables: &mut Tables, elf: &[u8]) -> Result<()> {
        let Self { root, pa, .. } = *self;
        let image = code(elf)?;
        let direct = self.direct;
        let len = self.len;

        // SAFETY: inactive, supervisor-owned NX span. All writable
        // pages were scrubbed at the preceding TLBI. Recheck every RX
        // byte (including padding) against the signed ELF before grant.
        let text = unsafe { core::slice::from_raw_parts(direct as *const u8, len as usize) };
        if !text.starts_with(image) || text[image.len()..].iter().any(|&x| x != 0) {
            return Err("tool code changed");
        }

        tables.withdraw_ram(pa)?;
        let maps = self.maps();
        for (off, size, flags) in maps {
            tables.map(root, BASE + off, pa + off, size, USER | flags, 0)?
        }
        machine::activate(tables.root, tables.low);

        Ok(())
    }
    fn close(self, n: Native, tables: &mut Tables, keep: bool) -> Result<()> {
        let maps = self.maps();
        let Self {
            direct, root, pa, ..
        } = self;
        machine::retire_user(root, tables.low);
        for (off, size, flags) in maps {
            for j in (off..off + size).step_by(PAGE as usize) {
                if tables.lookup(root, BASE + j).map_err(|_| "tool leaf")?.0
                    != machine::leaf(pa + j, USER | flags, 0, false)
                {
                    return Err("tool mapping changed");
                }
                tables
                    .set_leaf(root, BASE + j, 0)
                    .map_err(|_| "tool unmap")?;
            }
        }
        tables
            .prune(root, machine::TOP, BASE, BASE + 3 * BIG)
            .map_err(|_| "tool prune")?;
        tables.recycle_root(root).map_err(|_| "tool root")?;
        machine::activate(tables.root, tables.low);
        n.retire(&mut INITIAL.lock()).map_err(|_| "tool retire")?;
        tables.map(tables.root, direct, pa, BIG, 3, 0)?;
        machine::activate(tables.root, tables.low);
        let skip = if keep { self.len } else { 0 };
        // SAFETY: all mappings and the native window lease have retired.
        unsafe { core::ptr::write_bytes((direct + skip) as *mut u8, 0, (3 * BIG - skip) as usize) }

        Ok(())
    }
}
