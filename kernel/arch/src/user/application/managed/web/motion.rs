//! Same-ISA split execution and evacuation of an already running Nginx
//! master/worker. Only an authenticated controller can move a suspended
//! continuation. Code, IPC endpoints and stop witnesses are always local.
use super::*;
mod growth;
use crate::startup::fabric::{self, Permit, Window};
use core::sync::atomic::AtomicU32;
use glenda_module::assembly::fabric::{APP as APP_BYTES, PATH, Profile};
use memory::web::{CAPACITY, Region};
use sha2::{Digest, Sha256};
use threads::web as cpu;

const THREADS: usize = 4;
const HEADER: usize = 32 + THREADS * 64;
const MAGIC: u64 = 0x1314d5747; // GWM1, version 1
const RECORD: usize = 24 + context::BYTES;
const PLAN_CAPACITY: u64 = 16384;
pub(super) const WORKER: u64 = 3;
const MASTER: u64 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Carrier {
    Absent,
    Running,
    Stopped,
    Reserved,
    Installed,
    Started,
    Retired,
}
#[derive(Clone, Copy)]
struct Thread {
    state: Carrier,
    witness: [u64; 3],
    info: [u64; 8],
}
impl Thread {
    const EMPTY: Self = Self {
        state: Carrier::Absent,
        witness: [0; 3],
        info: [0; 8],
    };
    fn claim(&mut self, tid: u64, epoch: u64) {
        self.witness = [machine::ticks().max(1), epoch, tid];
    }
}

struct Movement {
    mode: u64,
    node: u64,
    manager: u64,
    point: u64,
    threads: [Thread; THREADS],
    count: usize,
    growth: growth::Growth,
    services: u8,
    regions: [Region; CAPACITY],
    windows: [Option<Window>; CAPACITY],
    ready: bool,
    draining: bool,
    live: bool,
    detached: u8,
}
static MOVE: Mutex<Movement> = Mutex::new(Movement {
    mode: 0,
    node: 0,
    manager: 0,
    point: 0,
    threads: [Thread::EMPTY; THREADS],
    count: 0,
    growth: growth::Growth::new(),
    services: 0,
    regions: [[0; 6]; CAPACITY],
    windows: [None; CAPACITY],
    ready: false,
    draining: false,
    live: false,
    detached: 0,
});

pub(super) fn configure(app: &Process, target: bool) -> Result<()> {
    let Ok(mask) = app.root.get(b"etc/glenda/web-move") else {
        return Ok(());
    };
    let &[mode @ (4 | 12)] = mask else {
        return Err("web mobility policy");
    };
    let p = Profile::parse(app.root.get(PATH)?)?;
    if p.node != if target { 2 } else { 1 }
        || p.app.is_none()
        || !app.policy.allows(8)
        || mode == 12 && !app.policy.allows(15)
    {
        return Err("web mobility assignment");
    }
    let ld = load(app.root, b"lib/ld-glenda.so.1")?;
    let point =
        Program::parse(ld, machine::MACHINE, 0x2000000)?.exported_entry(ld, "__glenda_resume")?;
    context::profile()?;
    let mut s = MOVE.lock();
    s.mode = u64::from(mode);
    s.node = p.node;
    s.point = point;
    for t in &mut s.threads {
        t.state = if target {
            Carrier::Reserved
        } else {
            Carrier::Running
        };
    }
    log(format_args!(
        "GLENDA:WEB opt-in node={} policy={mode} point={point:#x}",
        s.node
    ));
    Ok(())
}

pub(super) fn forward_maps() -> bool {
    let s = MOVE.lock();
    s.live && (s.node == 1 || s.threads[1].state != Carrier::Started)
}

pub(super) fn forward_words() -> bool {
    MOVE.lock().live
}
pub(super) fn forward_ports() -> bool {
    let s = MOVE.lock();
    s.mode == 12 && s.live
}

pub(in super::super::super) fn safe_point(frame: &Frame, pair: &Pair<'_>) -> bool {
    if !ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let tid = threads::current();
    if !(2..=5).contains(&tid) || threads::pid() != tid.min(3) {
        return false;
    }
    let (head, ack, tail, _) = pair.cursors();
    let mut s = MOVE.lock();
    if s.node != 1
        || frame.pc != s.point
        || s.live && !s.draining
        || s.growth.busy()
        || head != ack
        || ack != tail
        || s.threads[(tid - 2) as usize].state != Carrier::Running
        || slot(tid).is_some()
        || tid == 3 && !s.draining && !s.threads[2..].iter().all(|t| t.state == Carrier::Stopped)
        || !cpu::pause(tid)
    {
        return false;
    }
    let t = &mut s.threads[(tid - 2) as usize];
    t.state = Carrier::Stopped;
    t.claim(tid, 1);
    log(format_args!(
        "GLENDA:WEB stopped pid={} tid={tid} pc={:#x} outstanding=0 drain={}",
        tid.min(3),
        frame.pc,
        s.draining
    ));
    true
}

pub(super) fn event() -> u64 {
    let mut s = MOVE.lock();
    if s.node != 1 || s.ready {
        return 0;
    }
    if s.draining
        && s.threads.iter().enumerate().all(|(i, t)| {
            if i == 2 {
                t.state == Carrier::Retired
            } else {
                t.state == Carrier::Stopped
            }
        })
    {
        s.ready = true;
        return 8;
    }
    if !s.live && s.threads.iter().all(|t| t.state == Carrier::Stopped) {
        s.ready = true;
        return 7;
    }
    0
}

fn input<const N: usize>(ptr: u64, buf: &mut [u8; N]) -> Result<()> {
    if !copy_user(1, false, ptr, buf.as_mut_ptr() as u64, N as u64) {
        return Err("web input");
    }
    Ok(())
}
fn words<const N: usize>(ptr: u64) -> Result<[u64; N]> {
    let mut data = [0u64; N];
    if !copy_user(1, false, ptr, data.as_mut_ptr() as u64, (8 * N) as u64) {
        return Err("web input");
    }
    Ok(data)
}
fn put(ptr: u64, buf: &[u64]) -> Result<()> {
    if !copy_user(1, true, ptr, buf.as_ptr() as u64, buf.len() as u64 * 8) {
        return Err("web output");
    }
    Ok(())
}

impl Movement {
    fn check(&self) -> Result<()> {
        let mut pid = WORKER;
        let mut last = 0;
        let mut next = 0;
        let mut used = [false; 2];
        for (i, &[id, va, n, f, off, shared]) in self.regions[..self.count].iter().enumerate() {
            if pid == WORKER && id == MASTER {
                pid = MASTER;
                last = 0;
            }
            if pid != id
                || va < last
                || va < 0x400000
                || (va | n | off) % PAGE != 0
                || n == 0
                || !matches!(f, 0 | 1 | 3)
                || va.checked_add(n).is_none_or(|v| v > 256 << 20)
                || shared > 1
                || shared != 0 && va < MAP_BASE
            {
                return Err("web region order");
            }
            last = va + n;
            if f == 0 {
                if off != 0 || va < MAP_BASE {
                    return Err("web guard range");
                }
                continue;
            }
            used[(pid - 2) as usize] = true;
            if off == next {
                next = off
                    .checked_add(n)
                    .filter(|x| *x <= APP_BYTES)
                    .ok_or("web backing extent")?;
            } else if shared != 1
                || id != MASTER
                || !self.regions[..i].contains(&[WORKER, va, n, f, off, 1])
            {
                return Err("web backing alias");
            }
        }
        if used != [true; 2] {
            return Err("empty web address space");
        }
        let worker = self.regions[..self.count]
            .iter()
            .take_while(|r| r[0] == WORKER);
        let writable = |a: u64, n: u64| {
            worker.clone().any(|r| {
                r[3] == 3 && r[1] <= a && a.checked_add(n).is_some_and(|end| end <= r[1] + r[2])
            })
        };
        for i in 2..4 {
            let [_, _, _, arg, _, tp, stack, size] = self.threads[i].info;
            if size < 2048
                || stack % 16 != 0
                || arg % 8 != 0
                || !writable(stack, size)
                || !writable(arg, 8)
                || !writable(tp, 1)
                || (stack..stack + size).contains(&arg)
            {
                return Err("web pool stack or TLS");
            }
        }
        let [a, n] = self.threads[2].info[6..].try_into().unwrap();
        let [b, m] = self.threads[3].info[6..].try_into().unwrap();
        if a < b + m && b < a + n {
            return Err("web stack overlap");
        }
        Ok(())
    }

    fn plan(&mut self, app: &Process, manager: u64, ptr: u64, n: u64) -> Result<u64> {
        if self.manager != 0
            || manager == 0
            || n > PLAN_CAPACITY
            || ptr.checked_add(128 + PLAN_CAPACITY).is_none()
        {
            return Err("web plan sequence");
        }
        let p = Profile::parse(app.root.get(PATH)?)?;
        let backing = p.app.ok_or("web backing")?.backing;
        let mut image = Sha256::new();
        // Domain-separated immutable inputs. Per-node certificates, the
        // controller and its identity are intentionally not application data.
        image.update(b"Glenda Web v1");
        for path in [
            process::web_executable(app).0,
            b"lib/ld-glenda.so.1",
            b"usr/local/nginx/conf/nginx.conf",
            b"etc/glenda/listeners",
            b"etc/glenda/web-move",
        ] {
            let bytes = app.root.get(path)?;
            image.update((bytes.len() as u64).to_le_bytes());
            image.update(bytes);
        }
        let digest = image.finalize();
        let plan = ptr + 128;
        if self.node == 1 {
            if !self.ready
                || self.draining
                || n != 0
                || !self.threads.iter().all(|t| t.state == Carrier::Stopped)
            {
                return Err("incomplete web stop");
            }
            self.count = 0;
            for (i, t) in self.threads.iter_mut().enumerate() {
                t.info = cpu::info(2 + i as u64)?;
            }
            let mut next = 0;
            for pid in [WORKER, MASTER] {
                process::task(pid)
                    .as_ref()
                    .ok_or("web source missing")?
                    .address
                    .web_regions(pid, &mut self.regions, &mut self.count, &mut next)?;
            }
            self.check()?;
        } else {
            if n < HEADER as u64 || (n - HEADER as u64) % 48 != 0 {
                return Err("web plan size");
            }
            let header = words::<4>(plan)?;
            let count = (n - HEADER as u64) / 48;
            if header != [MAGIC, manager, self.mode, count] || count > CAPACITY as u64 {
                return Err("web plan binding");
            }
            self.count = count as usize;
            for (i, t) in self.threads.iter_mut().enumerate() {
                t.info = words(plan + 32 + i as u64 * 64)?;
            }
            for (i, r) in self.regions[..self.count].iter_mut().enumerate() {
                *r = words(plan + HEADER as u64 + i as u64 * 48)?;
            }
            self.check()?;
            process::web_worker(app, &self.threads.map(|t| t.info))?;
            for pid in [WORKER, MASTER] {
                let mut task = process::task(pid);
                let mem = &mut task.as_mut().ok_or("missing web target")?.address;
                mem.check_web(pid, &self.regions[..self.count])?;
                mem.reserve_web(pid, &self.regions[..self.count])?;
            }
        }
        put(ptr, &context::profile()?)?;
        if !copy_user(1, true, ptr + 64, digest.as_ptr() as u64, 32) {
            return Err("web profile output");
        }
        put(ptr + 96, &[backing[0], backing[1], p.epoch, self.point])?;
        put(plan, &[MAGIC, manager, self.mode, self.count as u64])?;
        for (i, t) in self.threads.iter().enumerate() {
            put(plan + 32 + i as u64 * 64, &t.info)?;
        }
        for (i, r) in self.regions[..self.count].iter().enumerate() {
            put(plan + HEADER as u64 + i as u64 * 48, r)?;
        }
        self.manager = manager;
        log(format_args!(
            "GLENDA:WEB stopped layout node={} ranges={} manager={manager}",
            self.node, self.count
        ));
        Ok((HEADER + self.count * 48) as u64)
    }

    fn all_bound(&self, pid: u64) -> bool {
        self.manager != 0
            && self.regions[..self.count]
                .iter()
                .enumerate()
                .all(|(i, r)| r[0] != pid || r[3] == 0 || self.windows[i].is_some())
    }
    fn regions(&self, pid: u64, ptr: u64) -> Result<u64> {
        let mut n = 0;
        for r in self.regions[..self.count]
            .iter()
            .filter(|r| r[0] == pid && r[3] != 0)
        {
            put(ptr.checked_add(n * 32).ok_or("web address")?, &r[1..5])?;
            n += 1;
        }
        Ok(n)
    }

    fn bind(&mut self, pid: u64, ptr: u64) -> Result<u64> {
        let [va, n, f, off, manager, alloc, join, mode] = words(ptr)?;
        if manager != self.manager || alloc != 1 || join != 1 || mode != self.node {
            return Err("web region generation");
        }
        let ranges = &self.regions[..self.count];
        let i = ranges
            .iter()
            .position(|r| r[..5] == [pid, va, n, f, off] && f != 0)
            .ok_or("unexpected web join")?;
        if self.windows[i].is_some() {
            return Ok(0);
        }
        if self.live && (pid != 2 || self.node == 1 && !self.draining) {
            return Err("web live remap");
        }
        let mut task = process::task(pid);
        let mem = &mut task.as_mut().ok_or("absent web task")?.address;
        let w = fabric::shared(
            self.node,
            Permit {
                manager_epoch: manager,
                alloc_gen: 1,
                join_gen: 1,
                offset: off,
                bytes: n,
                write: true,
            },
        )?;
        let install = (|| {
            if self.node == 1 {
                if !mem.permits(va, n, f as u8) {
                    return Err("web copy permissions");
                }
                let source = mem.alias(va);
                // SAFETY: The source is stopped and has no outstanding
                // loans. This new, exclusive extent is disjoint from RAM.
                fabric::with_range(&w, 0, n, true, |dest| unsafe {
                    core::ptr::copy_nonoverlapping(source as *const u8, dest, n as usize)
                })?;
            }
            fence(Ordering::SeqCst);
            mem.web_join(ranges[i], w, true)
        })();
        drop(task);
        if let Err(e) = install {
            // SAFETY: No aliases were published on the error path.
            unsafe { fabric::release(self.node, w) }?;
            return Err(e);
        }
        self.windows[i] = Some(w);
        for (j, r) in ranges
            .iter()
            .enumerate()
            .filter(|(j, r)| *j != i && r[3] != 0 && r[4] == off)
        {
            if r[5] != 1 || ranges[i][5] != 1 || r[0] == pid || r[1..] != ranges[i][1..] {
                return Err("web fork join");
            }
            let mut other = process::task(r[0]);
            other
                .as_mut()
                .ok_or("absent shared parent")?
                .address
                .web_join(*r, w, false)?;
            self.windows[j] = Some(w);
        }
        log(format_args!(
            "GLENDA:WEB map node={} pid={pid} va={va:#x} bytes={n} access={f} offset={off} shared={}",
            self.node, ranges[i][5]
        ));
        Ok(0)
    }

    fn snapshot(
        &mut self,
        app: &Process,
        pid: u64,
        tid: u64,
        ptr: u64,
        install: bool,
    ) -> Result<u64> {
        let mut record = [0u8; RECORD];
        let i = (tid - 2) as usize;
        if install {
            if self.node != 2 || self.threads[i].state != Carrier::Reserved || !self.all_bound(pid)
            {
                return Err("web destination not ready");
            }
            input(ptr, &mut record)?;
            if record[..24] != [0; 24] {
                return Err("foreign web evidence");
            }
            let task = process::task(pid);
            let mem = &task.as_ref().ok_or("missing web CPU root")?.address;
            let tls = [read(&record, 48), read(&record, 56)];
            let info = self.threads[i].info;
            let sp = read(&record, 40);
            if tls[0] == 0
                || tls[1] != 0
                || !mem.permits(tls[0], 1, 3)
                || tid >= 4 && info[5] != tls[0]
                || sp <= info[6]
                || sp > info[6] + info[7]
            {
                return Err("web context stack or TLS");
            }
            let frame = context::restore(
                &record[24..],
                self.point,
                tls,
                |va, n, f| mem.permits(va, n, f),
                [0, now(), app.boot.clock_hz()],
            )?;
            drop(task);
            let t = &mut self.threads[i];
            t.claim(tid, 2);
            put(ptr, &t.witness)?;
            cpu::stage(tid, frame)?;
            t.state = Carrier::Installed;
            log(format_args!(
                "GLENDA:WEB installed pid={pid} tid={tid} tls={:#x} sp={sp:#x}",
                tls[0]
            ));
        } else {
            let t = &self.threads[i];
            if self.node != 1 || t.state != Carrier::Stopped || t.witness[0] == 0 {
                return Err("web continuation not stopped");
            }
            context::export(&cpu::capture(tid)?, self.point, &mut record[24..])?;
            if !copy_user(1, true, ptr, record.as_ptr() as u64, RECORD as u64) {
                return Err("web context output");
            }
            put(ptr, &t.witness)?;
        }
        Ok(0)
    }

    fn detach(&mut self, pid: u64) {
        self.detached |= 1 << (pid - 2);
        if self.detached != 3 {
            return;
        }
        memory::web::detach();
        for i in 0..self.count {
            if let Some(w) = self.windows[i].take() {
                for alias in &mut self.windows[i + 1..self.count] {
                    if *alias == Some(w) {
                        *alias = None;
                    }
                }
                // SAFETY: Both address spaces and all their local CPU
                // continuations have been retired, including shared aliases.
                unsafe { fabric::release(self.node, w) }.unwrap_or_else(|e| fail(e));
            }
        }
        log(format_args!(
            "GLENDA:WEB detached node={} mappings=0",
            self.node
        ));
    }

    fn act(&mut self, app: &Process, op: u64, pid: u64, tid: u64, c: u64, d: u64) -> Result<u64> {
        if self.mode == 0 {
            return Err("web movement disabled");
        }
        if op == 0x250 && d == 128 + PLAN_CAPACITY {
            return self.plan(app, pid, tid, c);
        }
        if self.manager == 0 {
            return Err("missing web plan");
        }
        if op == 0x25a && c == 32 && d == 0
            || op == 0x25b && c == 32 && d <= 1
            || matches!(op, 0x25c | 0x25d) && tid | c | d == 0
        {
            return self.grow(op, pid, tid, d == 1);
        }
        if op == 0x25e && c == 16384 && d == self.node {
            return self.handover(pid, tid);
        }
        if pid | tid | c | d == 0 && self.node == 1 {
            if op == 0x258
                && !self.live
                && self.all_bound(3)
                && self.threads[2].state == Carrier::Retired
            {
                for i in [1, 3] {
                    cpu::release(2 + i as u64)?;
                    self.threads[i].state = Carrier::Running;
                    self.threads[i].witness = [0; 3];
                }
                self.live = true;
                self.ready = false;
                return Ok(0);
            }
            if op == 0x259 && self.live && self.mode == 12 && !self.draining && !self.growth.busy()
            {
                self.draining = true;
                return Ok(0);
            }
        }
        if !matches!(pid, 2 | 3) {
            return Err("web subject");
        }
        match op {
            0x256 if c == CAPACITY as u64 * 32 && d == 0 => return self.regions(pid, tid),
            0x257 if c == 64 && d == 0 => return self.bind(pid, tid),
            _ => {}
        }
        if !(2..=5).contains(&tid) || pid != tid.min(3) {
            return Err("web thread subject");
        }
        let i = (tid - 2) as usize;
        let t = self.threads[i];
        match op {
            0x251 | 0x252 if d == RECORD as u64 => self.snapshot(app, pid, tid, c, op == 0x252),
            0x253
                if self.node == 2 && d == 2 && t.witness[0] != 0 && words::<3>(c)? == t.witness =>
            {
                if t.state == Carrier::Started {
                    return Ok(0);
                }
                if t.state != Carrier::Installed || !self.all_bound(pid) {
                    return Err("web start before install");
                }
                fence(Ordering::Acquire);
                cpu::release(tid)?;
                self.threads[i].state = Carrier::Started;
                self.live = true;
                log(format_args!(
                    "GLENDA:WEB resumed pid={pid} tid={tid} runGen=2 window=2"
                ));
                Ok(0)
            }
            0x254 if self.node == 2 && c == 0 && d == 2 && t.witness[0] != 0 => {
                Ok(u64::from(t.state == Carrier::Started))
            }
            0x255
                if self.node == 1
                    && d == 0
                    && t.witness[0] != 0
                    && words::<3>(c)? == t.witness
                    && self.all_bound(pid) =>
            {
                if t.state == Carrier::Retired {
                    return Ok(0);
                }
                if t.state != Carrier::Stopped {
                    return Err("web retirement without stop");
                }
                cpu::retire(tid)?;
                self.threads[i].state = Carrier::Retired;
                if pid == MASTER
                    || self.threads[1..]
                        .iter()
                        .all(|t| t.state == Carrier::Retired)
                {
                    drop(process::task(pid).take());
                    self.detach(pid);
                }
                log(format_args!(
                    "GLENDA:WEB retired pid={pid} tid={tid} logical_exit=false"
                ));
                Ok(0)
            }
            _ => Err("invalid web transition"),
        }
    }

    // Keep coherent object offsets unchanged. The disjoint second
    // interval is local to B's worker after the event loop has moved.
    fn local_word(&self, va: u64) -> bool {
        if self.node != 2 || self.threads[1].state != Carrier::Started || va >= APP_BYTES {
            return false;
        }
        let task = process::task(3);
        task.as_ref().is_some_and(|t| t.address.private_word(va))
    }

    fn wait(&self, op: u64, a: u64, b: u64, c: u64, d: u64) -> Result<u64> {
        if !self.live || !self.all_bound(3) {
            return Err("web word before join");
        }
        let ranges = self.regions[..self.count]
            .iter()
            .filter(|r| r[0] == 3 && r[3] == 3);
        match op {
            0x247 if c | d == 0 && b % 4 == 0 => {
                let q = lookup(a).ok_or("web ticket retired")?;
                if q.p[1] != 3 || !matches!((q.p[6], q.p[4]), (8, 7) | (46, 1..=3)) {
                    return Err("web word ticket");
                }
                ranges
                    .filter(|r| r[1] <= b && b < r[1] + r[2])
                    .map(|r| r[4] + (b - r[1]))
                    .next()
                    .or_else(|| self.local_word(b).then(|| APP_BYTES + b))
                    .ok_or("web word not mapped")
            }
            0x248 if self.node == 2 && b | c | d == 0 && a % 4 == 0 => {
                let va = if a >= APP_BYTES && self.local_word(a - APP_BYTES) {
                    a - APP_BYTES
                } else {
                    let r = ranges
                        .filter(|r| r[4] <= a && a < r[4] + r[2])
                        .next()
                        .ok_or("web word offset")?;
                    r[1] + (a - r[4])
                };
                let task = process::task(3);
                let mem = &task.as_ref().ok_or("missing web worker")?.address;
                if !mem.permits(va, 4, 3) {
                    return Err("web word rights");
                }
                // SAFETY: Aligned four-byte word in a live, coherent
                // range, sampled once using the same width as the waiter.
                let value =
                    unsafe { (&*(mem.alias(va) as *const AtomicU32)).load(Ordering::Acquire) };
                Ok(value.into())
            }
            0x249
                if self.node == 2
                    && self.mode == 12
                    && ((3..=5).contains(&a)
                        || (6..=64).contains(&a) && self.threads[1].state == Carrier::Started)
                    && (64..PAGE).contains(&b)
                    && d > 0
                    && d <= PAGE - b =>
            {
                // The musl adapter reserves the top 67 pages of its heap
                // for 64 result slots, join records and loader scratch.
                let va = HEAP + HEAP_BYTES - (68 - a) * PAGE + b;
                let task = process::task(3);
                let mem = &task.as_ref().ok_or("missing web worker")?.address;
                if !mem.permits(va, d, 2) || !copy_user(1, false, c, mem.alias(va), d) {
                    return Err("web wait result");
                }
                fence(Ordering::Release);
                Ok(d)
            }
            _ => Err("web wait method"),
        }
    }
}

pub(in super::super::super) fn detached(pid: u64) {
    if !matches!(pid, 2 | 3) || !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let mut s = MOVE.lock();
    if s.manager != 0 {
        s.detach(pid);
    }
}

pub(super) fn command(app: &Process, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let mut s = MOVE.lock();
    let result = if op < 0x250 {
        s.wait(op, a, b, c, d)
    } else {
        s.act(app, op, a, b, c, d)
    };
    if matches!(op, 0x250 | 0x255 | 0x257 | 0x25b..=0x25d) {
        machine::publish_user(process::root());
    }
    result.unwrap_or_else(|e| {
        log(format_args!("GLENDA:WEB op={op:#x} rejected {e}"));
        errno(22)
    })
}
