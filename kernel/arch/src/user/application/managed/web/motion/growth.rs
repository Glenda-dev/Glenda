//! Admission for anonymous growth after the first thread has left. A
//! successful mmap is not returned before the new range has been joined on
//! both machines. No live range or alias is ever recycled by this path.
use super::*;

#[derive(Clone, Copy)]
enum Stage {
    New(Region, Window),
    Retiring(usize, bool),
}

pub(super) struct Growth {
    seq: u64,
    pending: Option<(u64, [u64; 4])>,
    stage: Option<Stage>,
    first: Option<usize>,
    created: usize,
    // Only a completed 62/63 drain makes a whole VA range hintable again.
    // Its backing stays retired. The next allocation has a distinct offset.
    retired: Option<(u64, u64)>,
    next_va: u64,
    next_off: u64,
}
impl Growth {
    pub(super) const fn new() -> Self {
        Self {
            seq: 1,
            pending: None,
            stage: None,
            first: None,
            created: 0,
            retired: None,
            next_va: MAP_BASE,
            next_off: 0,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some() || self.stage.is_some()
    }
}

static SERVICES: Mutex<[u8; 16384]> = Mutex::new([0; 16384]);

impl Movement {
    fn next(&self, hint: u64, n: u64) -> Result<[u64; 4]> {
        let mut start = self.growth.next_va;
        let mut offset = self.growth.next_off;
        for &[pid, va, len, f, off, _] in &self.regions[..self.count] {
            if pid == WORKER {
                start = start.max(va + len);
            }
            if f != 0 {
                offset = offset.max(off + len);
            }
        }
        // A non-fixed mmap can ignore any hint other than the exact
        // tombstone. Both participants derive this choice independently.
        if self.growth.retired == Some((hint, n)) {
            start = hint;
        }
        if n == 0
            || n % PAGE != 0
            || start > APP_BYTES
            || offset > APP_BYTES
            || n > APP_BYTES - start
            || n > APP_BYTES - offset
            || self.count >= CAPACITY
            // Each creation reserves its own 60/63 record and a tombstone
            // in the coordinator. Releasing an extent never reuses its Op.
            || self.growth.created >= CAPACITY
        {
            return Err("web growth capacity");
        }
        Ok([start, n, 3, offset])
    }

    fn request(&self, ticket: u64) -> Result<[u64; 4]> {
        let q = lookup(ticket).ok_or("absent map request")?;
        let p = q.p;
        if p[1] == WORKER && p[4..7] == [3, 24, 6] {
            let len = p[8]
                .checked_next_multiple_of(PAGE)
                .ok_or("web unmap length")?;
            let i = self.extension(p[7], len)?;
            return Ok([p[7], len, 0, self.regions[i][4]]);
        }
        let prot = p[9] as u32;
        let flags = (p[9] >> 32) as u32;
        // Memory.Map(addr,len,prot,flags,fd,offset). Only non-fixed private
        // anonymous RW mappings may extend this profile's application arena.
        if p[1] != WORKER
            || p[4..7] != [1, 44, 6]
            || p[8] == 0
            || prot != 3
            || flags & 0x33 != 0x22
            || p[10] != u32::MAX as u64
            || p[11] as u32 != 0
        {
            return Err("unsupported live web mapping");
        }
        self.next(
            p[7],
            p[8].checked_next_multiple_of(PAGE)
                .ok_or("web mapping size")?,
        )
    }

    fn extension(&self, va: u64, len: u64) -> Result<usize> {
        let start = self.growth.first.ok_or("no live web extensions")?;
        (start..self.count)
            .find(|&i| {
                let r = self.regions[i];
                r[0] == WORKER
                    && r[1] == va
                    && r[2] == len
                    && r[3] == 3
                    && r[5] == 0
                    && self.windows[i].is_some()
            })
            .ok_or("web unmap requires one private extension")
    }

    pub(super) fn grow(&mut self, op: u64, id: u64, ptr: u64, remove: bool) -> Result<u64> {
        if !self.live || !self.all_bound(WORKER) || self.detached != 0 {
            return Err("inactive mapping session");
        }
        if op == 0x25a {
            if self.node != 1 || self.growth.busy() {
                return Err("map authority");
            }
            let r = match self.request(id) {
                Err("web growth capacity" | "web mapping size") => return Ok(errno(12)),
                result => result?,
            };
            put(ptr, &r)?;
            self.growth.pending = Some((id, r));
            return Ok(0);
        }
        if id != self.growth.seq + 1 {
            return Err("stale map sequence");
        }
        match op {
            0x25b if self.growth.stage.is_none() => self.prepare_change(ptr, remove)?,
            0x25d => {
                let Some(Stage::Retiring(i, false)) = self.growth.stage else {
                    return Err("web seal stage");
                };
                let mut task = process::task(WORKER);
                let mem = &mut task.as_mut().ok_or("web seal task")?.address;
                mem.web_seal(self.regions[i], self.windows[i].ok_or("web seal frame")?)?;
                fence(Ordering::SeqCst);
                self.growth.stage = Some(Stage::Retiring(i, true));
            }
            0x25c => self.publish_change(id)?,
            _ => return Err("web map stage"),
        }
        log(format_args!(
            "GLENDA:WEB layout node={} seq={id} stage={op:#x}",
            self.node
        ));
        Ok(0)
    }

    fn prepare_change(&mut self, ptr: u64, remove: bool) -> Result<()> {
        let mut r = words::<4>(ptr)?;
        let [va, n, flags, off] = r;
        if flags != 3 {
            return Err("web extension rights");
        }
        if remove {
            r[2] = 0;
        }
        if self.node == 1 {
            let (ticket, expected) = self.growth.pending.ok_or("growth without request")?;
            if expected != r || self.request(ticket)? != r {
                return Err("map witness");
            }
        } else if self.threads[1].state != Carrier::Reserved {
            return Err("growth after evacuation");
        }
        if remove {
            let i = self.extension(va, n)?;
            if self.regions[i][4] != off {
                return Err("stale web backing");
            }
            self.growth.stage = Some(Stage::Retiring(i, false));
            return Ok(());
        }
        if self.next(va, n)? != r {
            return Err("stale growth");
        }
        let mut task = process::task(WORKER);
        let mem = &mut task.as_mut().ok_or("missing extension root")?.address;
        let range = [WORKER, va, n, flags, off, 0];
        mem.check_vacant(va, n)?;
        let w = fabric::shared(
            self.node,
            Permit {
                manager_epoch: self.manager,
                alloc_gen: 1,
                join_gen: 1,
                offset: off,
                bytes: n,
                write: true,
            },
        )?;
        if let Err(e) = mem.web_prepare(range, w) {
            // SAFETY: Only empty table paths were prepared. No leaf or
            // supervisor alias has ever been published for this window.
            unsafe { fabric::release(self.node, w) }?;
            return Err(e);
        }
        self.growth.stage = Some(Stage::New(range, w));
        Ok(())
    }

    fn publish_change(&mut self, id: u64) -> Result<()> {
        match self.growth.stage {
            Some(Stage::New(range, w)) => {
                let mut task = process::task(WORKER);
                let mem = &mut task.as_mut().ok_or("missing web root")?.address;
                fence(Ordering::SeqCst);
                mem.web_join(range, w, true)?;
                self.growth.first.get_or_insert(self.count);
                self.growth.created += 1;
                self.regions[self.count] = range;
                self.windows[self.count] = Some(w);
                self.count += 1;
                if self.growth.retired == Some((range[1], range[2])) {
                    self.growth.retired = None;
                }
                self.growth.next_va = self.growth.next_va.max(range[1] + range[2]);
                self.growth.next_off = range[4] + range[2];
            }
            Some(Stage::Retiring(i, true)) => {
                let w = self.windows[i].ok_or("sealed web frame")?;
                // SAFETY: 62 already removed this unsplit extension's
                // user and supervisor leaves. No fork alias references it.
                unsafe { fabric::release(self.node, w) }?;
                self.growth.retired = Some((self.regions[i][1], self.regions[i][2]));
                self.regions.copy_within(i + 1..self.count, i);
                self.windows.copy_within(i + 1..self.count, i);
                self.count -= 1;
                self.windows[self.count] = None;
                self.regions[self.count] = [0; 6];
            }
            _ => return Err("missing web publish proof"),
        }
        self.growth.seq = id;
        self.growth.pending = None;
        self.growth.stage = None;
        Ok(())
    }

    pub(super) fn handover(&mut self, stage: u64, ptr: u64) -> Result<u64> {
        let ok = match stage {
            4 => {
                !self.live
                    && self.services == 0
                    && self.threads.iter().all(|t| {
                        t.state
                            == if self.node == 1 {
                                Carrier::Stopped
                            } else {
                                Carrier::Reserved
                            }
                    })
            }
            5 => {
                self.services == 4
                    && self.live
                    && self.mode == 12
                    && (self.node == 1 && self.draining && self.ready
                        || self.node == 2 && self.threads[3].state == Carrier::Reserved)
            }
            _ => false,
        };
        if !ok || self.growth.busy() {
            return Err("web control transition");
        }
        let mut bytes = SERVICES.lock();
        if self.node == 2 {
            input(ptr, &mut *bytes)?;
        }
        let result = resident::handover(stage, self.node, &mut bytes[..]);
        let copied = result.is_ok()
            && (self.node == 2
                || copy_user(1, true, ptr, bytes.as_ptr() as u64, bytes.len() as u64));
        bytes.fill(0);
        result?;
        if !copied {
            return Err("web control output");
        }
        self.services = stage as u8;
        log(format_args!(
            "GLENDA:WEB control node={} stage={stage} bytes=16384",
            self.node
        ));
        Ok(0)
    }
}
