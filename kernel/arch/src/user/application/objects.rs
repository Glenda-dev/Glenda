//! Additional native objects are selected only from the approved root.
//! Their fixed slots are per-image. A staged library has no executable
//! mapping until publication and an aborted object can be staged afresh.
use super::*;
use sha2::{Digest, Sha256};

const FIRST: u64 = 0x2400000;
const END: u64 = 0x3400000;
const COUNT: usize = ((END - FIRST) / BIG) as usize;

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Dormant,
    Staged(u64),
    Published,
}

#[derive(Clone, Copy)]
struct Object {
    file: &'static [u8],
    bias: u64,
    digest: [u8; 32],
    state: State,
}
#[derive(Clone, Copy)]
pub(super) struct Objects {
    items: [Option<Object>; COUNT],
    next: u64,
    seq: u64,
}

impl Objects {
    pub const fn new() -> Self {
        Self {
            items: [None; COUNT],
            next: FIRST,
            seq: 0,
        }
    }

    pub fn stable_sequence(&self) -> Option<u64> {
        (!self.busy()).then_some(self.seq)
    }

    pub fn busy(&self) -> bool {
        self.items
            .iter()
            .flatten()
            .any(|obj| matches!(obj.state, State::Staged(_)))
    }

    pub fn stage(
        &mut self,
        mem: &mut Address,
        root: Root<'static>,
        load_id: u64,
        name: &[u8],
        out: &mut [u64; 8],
    ) -> Result<()> {
        if load_id == 0
            || name.is_empty()
            || name.len() > 255
            || name.contains(&b'/')
            || name.contains(&0)
            || name == b"ld-glenda.so.1"
        {
            return Err("invalid library name");
        }
        let mut path = [0u8; 260];
        path[..5].copy_from_slice(b"/lib/");
        path[5..5 + name.len()].copy_from_slice(name);
        let file = load(root, &path[..5 + name.len()])?;
        let existing = self
            .items
            .iter()
            .position(|v| v.is_some_and(|o| core::ptr::eq(o.file, file)));
        let index = existing
            .or_else(|| self.items.iter().position(Option::is_none))
            .ok_or("native library capacity")?;
        let bias = self.items[index].map_or(self.next, |o| o.bias);
        let image = Program::parse(file, machine::MACHINE, bias)?;
        let end = image
            .loads
            .iter()
            .map(|l| l.va + l.bytes)
            .max()
            .ok_or("empty library")?
            .next_multiple_of(BIG);
        if image.bias != bias
            || image.interpreter.is_some()
            || image.phdr == 0
            || end > END
            || !image.loads.iter().any(|s| s.rights == 5)
        {
            return Err("unsupported native library");
        }
        if existing.is_none() {
            mem.image(&image, bias, END, false)?;
            mem.seal(bias, end)?;
            self.next = end;
            self.items[index] = Some(Object {
                file,
                bias,
                digest: Sha256::digest(file).into(),
                state: State::Dormant,
            });
        }
        let object = self.items[index].as_mut().ok_or("library reservation")?;
        match object.state {
            State::Published => (),
            State::Staged(id) if id == load_id => (),
            State::Staged(_) => return Err("concurrent native library load"),
            State::Dormant => {
                mem.stage_object(&image, existing.is_some())?;
                object.state = State::Staged(load_id);
            }
        }
        out[0] = index as u64 + 1;
        out[1] = bias;
        out[2] = image.phdr;
        out[3] = u64::from(image.phnum) | ((object.state == State::Published) as u64) << 32;
        for (word, part) in out[4..].iter_mut().zip(object.digest.chunks_exact(8)) {
            *word = u64::from_le_bytes(part.try_into().unwrap());
        }
        Ok(())
    }

    pub fn finish(&mut self, mem: &mut Address, id: u64, publish: bool) -> Result<u64> {
        if id == 0 || self.seq == u64::MAX {
            return Err("invalid image sequence");
        }
        for obj in self
            .items
            .iter_mut()
            .flatten()
            .filter(|item| item.state == State::Staged(id))
        {
            let image = Program::parse(obj.file, machine::MACHINE, obj.bias)?;
            mem.finish_object(&image, publish)?;
            obj.state = if publish {
                State::Published
            } else {
                State::Dormant
            };
        }
        if !publish {
            return Ok(0);
        }
        self.seq += 1;
        Ok(self.seq)
    }
}

pub(super) fn request(
    app: &Process,
    mem: &mut Address,
    objects: &mut Objects,
    op: u64,
    id: u64,
    b: u64,
    c: u64,
    d: u64,
) -> u64 {
    let result = match op {
        10 if c > 0
            && c <= 255
            && app.service.owns(b, c)
            && app.service.owns(d, 64)
            && d % 8 == 0 =>
        {
            // SAFETY: This request uses only signed module-owned buffers.
            // Stage into independent output first so inputs may overlap.
            let name = unsafe { core::slice::from_raw_parts(b as *const u8, c as usize) };
            let mut out = [0; 8];
            objects.stage(mem, app.root, id, name, &mut out).map(|_| {
                // SAFETY: Checked, aligned and the Go caller is stopped.
                unsafe {
                    (d as *mut [u64; 8]).write(out);
                }
                0
            })
        }
        11 | 12 if (b | c | d) == 0 => objects.finish(mem, id, op == 11),
        _ => return errno(22),
    };
    // seal() can replace the active root. All publication happens on
    // this CPU before the next application continuation.
    machine::publish_user(mem.root);
    match result {
        Ok(value) => value,
        Err("missing rootfs file") => errno(2),
        Err(e) => {
            log(format_args!("native image: {e}"));
            errno(8)
        }
    }
}
