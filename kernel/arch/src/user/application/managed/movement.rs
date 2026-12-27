//! Local stop evidence never travels with GMG1. A staging failure cannot
//! schedule a stopped source or a partially installed target.
use super::*;
use crate::startup::fabric::{self, Permit, Window};
use glenda_module::assembly::fabric::Profile;
use sha2::{Digest, Sha256};

mod admission;

pub(super) const POINT: u64 = 0x1f020;
const N: usize = 16;
const RECORD: usize = 24 + context::BYTES;
const PROFILE: u64 = 120;
pub(super) struct Move {
    pub(super) private: bool,
    hold: Option<admission::Hold>,
    prepared: [bool; N],
    copied: [u64; N],
    evidence: [u64; 3],
    started: bool,
    regions: [[u64; 4]; N],
    count: usize,
    windows: [Option<Window>; N],
    manager: u64,
}

impl Move {
    pub(super) const fn new() -> Self {
        Self {
            private: false,
            hold: None,
            prepared: [false; N],
            copied: [0; N],
            evidence: [0; 3],
            started: false,
            regions: [[0; 4]; N],
            count: 0,
            windows: [None; N],
            manager: 0,
        }
    }
    fn claim(&mut self, generation: u64) {
        self.evidence = [machine::ticks().max(1), generation, 1];
    }
    fn all_bound(&self) -> bool {
        self.count != 0
            && (0..self.count).all(|i| {
                if self.private {
                    self.prepared[i] && self.copied[i] == self.regions[i][1]
                } else {
                    self.windows[i].is_some()
                }
            })
    }
    fn contains(&self, va: u64, len: u64, rights: u8) -> bool {
        self.regions[..self.count].iter().any(|&[at, n, flags, _]| {
            at <= va
                && va.checked_add(len).is_some_and(|end| end <= at + n)
                && flags & rights as u64 == rights as u64
        })
    }
    fn release(&mut self, node: u64) {
        for w in self.windows.iter_mut().filter_map(Option::take) {
            // SAFETY: both callers retire the stopped task before releasing
            // its joins. The copying alias does not escape with_range().
            unsafe { fabric::release(node, w) }.unwrap_or_else(|e| fail(e));
        }
    }
}

pub(in super::super) fn release() {
    let mut s = APP.lock();
    let node = s.node;
    if s.mobile {
        s.movement.release(node);
    }
}

pub(in super::super) fn safe_point(frame: &Frame, pair: &Pair<'_>) -> bool {
    if frame.pc != POINT || threads::current() != TID || threads::pid() != PID {
        return false;
    }
    let (head, ack, tail, _) = pair.cursors();
    let mut s = APP.lock();
    if !s.mobile
        || s.node != 1
        || s.phase != Phase::Running
        || s.ticket[0] != 0
        || s.loan != 0
        || !s.sealed
        || head != ack
        || ack != tail
        || !threads::suspend_application()
    {
        return false;
    }
    s.phase = Phase::Stopped;
    s.movement.claim(1);
    log(format_args!(
        "GLENDA:APP stopped pid={PID} tid={TID} pc={POINT:#x} outstanding=0"
    ));
    true
}

fn out(ptr: u64, b: &[u8]) -> Result<u64> {
    if copy_user(1, true, ptr, b.as_ptr() as u64, b.len() as u64) {
        Ok(0)
    } else {
        Err("application output")
    }
}
fn input<T>(ptr: u64, b: &mut T) -> Result<()> {
    if copy_user(
        1,
        false,
        ptr,
        core::ptr::from_mut(b) as u64,
        core::mem::size_of::<T>() as u64,
    ) {
        Ok(())
    } else {
        Err("application input")
    }
}
fn profile(app: &Process, ptr: u64) -> Result<u64> {
    // Startup validated the signed device assignment. Only shared
    // placements have an application memory driver.
    let p = Profile::parse(app.root.get(glenda_module::assembly::fabric::PATH)?)?;
    if app.root.get(b"etc/glenda/node")? != [p.node as u8] || !matches!(p.node, 1 | 2) {
        return Err("unexpected move assignment");
    }
    let mut b = [0u8; PROFILE as usize];
    for (chunk, x) in b.chunks_exact_mut(8).zip(context::profile()?) {
        chunk.copy_from_slice(&x.to_le_bytes());
    }
    b[64..96].copy_from_slice(&Sha256::digest(load(app.root, b"bin/work")?));
    match (app.root.get(b"etc/glenda/application")?, p.app) {
        (b"move-v1\n", Some(a)) => {
            b[96..104].copy_from_slice(&a.backing[0].to_le_bytes());
            b[104..112].copy_from_slice(&a.backing[1].to_le_bytes());
        }
        (b"move-private-v1\n", None) => {
            let identity = app.root.get(b"etc/glenda/private-space")?;
            if identity.len() != 16 || identity == [0; 16] {
                return Err("private space assignment");
            }
            b[96..112].copy_from_slice(identity);
        }
        _ => return Err("migration backing class"),
    }
    b[112..].copy_from_slice(&p.epoch.to_le_bytes());
    out(ptr, &b)
}

fn regions(m: &mut Move, ptr: u64) -> Result<u64> {
    if m.count == 0 {
        let task = process::task(PID);
        m.count = task
            .as_ref()
            .ok_or("absent application")?
            .address
            .regions(&mut m.regions)?;
        if m.count == 0 {
            return Err("empty application");
        }
    }
    if !copy_user(1, true, ptr, m.regions.as_ptr() as u64, m.count as u64 * 32) {
        return Err("map output");
    }
    Ok(m.count as u64)
}

fn bind(m: &mut Move, node: u64, ptr: u64) -> Result<u64> {
    let mut args = [0u64; 8];
    input(ptr, &mut args)?;
    let [va, n, flags, off, manager, alloc, join, mode] = args;
    let i = m.regions[..m.count]
        .iter()
        .position(|r| *r == [va, n, flags, off])
        .ok_or("migration map mismatch")?;
    if manager == 0
        || (m.manager != 0 && manager != m.manager)
        || node != mode
        || alloc != 1
        || join != 1
    {
        return Err("migration epoch mismatch");
    }
    if m.windows[i].is_some() {
        return Ok(0);
    }
    let mut task = process::task(PID);
    let mem = &mut task.as_mut().ok_or("absent application")?.address;
    if !mem.permits(va, n, 3) {
        return Err("migration source permissions");
    }
    if m.private {
        // This path only stages the sole static task in local ordinary RAM.
        // Its immutable identity and every writable extent were enumerated
        // under the stopped/never-run gate. No application BAR is granted.
        m.prepared[i] = true;
        m.manager = manager;
        return Ok(0);
    }
    let w = fabric::shared(
        node,
        Permit {
            manager_epoch: manager,
            alloc_gen: alloc,
            join_gen: join,
            offset: off,
            bytes: n,
            write: true,
        },
    )?;
    let install = (|| {
        if node == 1 {
            let src = mem.alias(va);
            // SAFETY: the task is suspended with no loans. Its private
            // ordinary RAM is disjoint from the just-granted BAR range.
            fabric::with_range(&w, 0, n, true, |dst| unsafe {
                core::ptr::copy_nonoverlapping(src as *const u8, dst, n as usize)
            })?;
        }
        fence(Ordering::SeqCst);
        mem.join(va, &w)
    })();
    drop(task);
    machine::publish_user(process::root());
    if let Err(e) = install {
        // SAFETY: join is transactional up to its first leaf publication.
        unsafe { fabric::release(node, w) }?;
        return Err(e);
    }
    m.windows[i] = Some(w);
    m.manager = manager;
    log(format_args!(
        "GLENDA:APP joined node={node} va={va:#x} bytes={n} manager={manager}"
    ));
    Ok(0)
}

// Only export a stopped source or fill an unreleased destination. The
// supervisor derives the user address from its local range cursor. A peer
// cannot select an address or reuse a prefix through a late completion.
fn private_chunk(m: &mut Move, node: u64, ptr: u64, range: u64) -> Result<u64> {
    let va = range & 0x7fff_ffff;
    let install = range & (1 << 31) != 0;
    let n = range >> 32;
    if !m.private
        || install != (node == 2)
        || n == 0
        || n > 192 * 1024
        || (va | n) & (PAGE - 1) != 0
    {
        return Err("private migration chunk");
    }
    let i = (0..m.count)
        .find(|&i| {
            let [start, bytes, f, _] = m.regions[i];
            m.prepared[i] && f == 3 && start + m.copied[i] == va && n <= bytes - m.copied[i]
        })
        .ok_or("private migration cursor")?;
    let task = process::task(PID);
    let mem = &task.as_ref().ok_or("private migration task")?.address;
    if !mem.permits(va, n, 3) || !copy_user(1, node == 1, ptr, mem.alias(va), n) {
        return Err("private migration copy");
    }
    m.copied[i] += n;
    if m.copied[i] == m.regions[i][1] {
        fence(Ordering::SeqCst);
        log(format_args!(
            "GLENDA:APP private node={node} region={} bytes={}",
            i + 1,
            m.copied[i]
        ));
    }
    Ok(0)
}

fn apply(app: &Process, op: u64, a: u64, b: u64, c: u64, d: u64) -> Result<u64> {
    if op == 0x216 && a | b == 0 && d == PROFILE {
        return profile(app, c);
    }
    if a != PID || b != TID {
        return Err("migration subject");
    }
    let mut s = APP.lock();
    if !s.mobile {
        return Err("not a mobile task");
    }
    let node = s.node;
    match op {
        0x217 if node == 1 && s.phase == Phase::Stopped && d == RECORD as u64 => {
            let mut record = [0u8; RECORD];
            for (chunk, x) in record.chunks_exact_mut(8).zip(s.movement.evidence) {
                chunk.copy_from_slice(&x.to_le_bytes());
            }
            context::export(&threads::capture()?, POINT, &mut record[24..])?;
            out(c, &record)
        }
        0x218
            if node == 2
                && s.phase == Phase::Target
                && d == RECORD as u64
                && s.movement.all_bound() =>
        {
            let mut record = [0u8; RECORD];
            input(c, &mut record)?;
            if record[..24] != [0; 24] {
                return Err("foreign witness");
            }
            let task = process::task(PID);
            let mem = &task.as_ref().ok_or("missing target")?.address;
            let frame = context::restore(
                &record[24..],
                POINT,
                [0, 0],
                |va, n, f| mem.permits(va, n, f) || s.movement.contains(va, n, f),
                [0, now(), app.boot.clock_hz()],
            )?;
            drop(task);
            s.movement.claim(2);
            if !copy_user(1, true, c, s.movement.evidence.as_ptr() as u64, 24) {
                return Err("target evidence");
            }
            threads::stage(frame)?;
            s.phase = Phase::Installed;
            Ok(0)
        }
        0x219 if node == 2 && d == 2 => {
            let mut w = [0u64; 3];
            input(c, &mut w)?;
            if w != s.movement.evidence || w[0] == 0 {
                return Err("start evidence");
            }
            if s.movement.started {
                return Ok(0);
            }
            if s.phase != Phase::Installed {
                return Err("target not installed");
            }
            fence(Ordering::Acquire);
            threads::release()?;
            s.phase = Phase::Running;
            s.movement.started = true;
            s.sealed = true;
            s.revoked = true;
            log(format_args!(
                "GLENDA:APP resumed pid={PID} tid={TID} runGen=2 window=2"
            ));
            Ok(0)
        }
        0x21a if node == 2 && c == 0 && d == 2 && s.movement.evidence[0] != 0 => {
            Ok(u64::from(s.movement.started))
        }
        0x21b if node == 1 && d == 0 && s.movement.all_bound() && s.phase == Phase::Stopped => {
            let mut w = [0u64; 3];
            input(c, &mut w)?;
            if w != s.movement.evidence || w[0] == 0 {
                return Err("retire evidence");
            }
            threads::retire()?;
            drop(process::task(PID).take());
            s.phase = Phase::Retired;
            s.movement.release(node);
            machine::publish_user(process::root());
            Ok(0)
        }
        0x21c if d == N as u64 * 32 && s.loan != 0 => {
            log(format_args!(
                "GLENDA:APP admission busy pid={PID} active_output=1"
            ));
            Ok(errno(16))
        }
        0x21c if matches!(s.phase, Phase::Stopped | Phase::Target) && d == N as u64 * 32 => {
            regions(&mut s.movement, c)
        }
        0x21d if matches!(s.phase, Phase::Stopped | Phase::Target) && d == 64 => {
            bind(&mut s.movement, node, c)
        }
        0x21e
            if matches!((node, s.phase), (1, Phase::Stopped) | (2, Phase::Target))
                && s.loan == 0
                && s.ticket[0] == 0 =>
        {
            private_chunk(&mut s.movement, node, c, d)
        }
        0x21f
            if node == 1
                && s.movement.private
                && s.movement.count == 0
                && s.phase == Phase::Stopped
                && d == 0
                && app.root.get(b"etc/glenda/private-admission") == Ok(b"holds-v1\n") =>
        {
            let result = admission::change(&mut s.movement.hold, c);
            // Creating or retiring a companion root can activate the
            // supervisor page tables. Do not return with those active.
            machine::publish_user(process::root());
            result
        }
        _ => Err("invalid migration transition"),
    }
}

pub(super) fn command(app: &Process, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    apply(app, op, a, b, c, d).unwrap_or_else(|e| {
        log(format_args!("GLENDA:APP op={op:#x} rejected {e}"));
        errno(22)
    })
}
