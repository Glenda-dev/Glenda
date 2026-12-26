//! Boot-only native carrier backend for the signed Receive diagnostic.
//! One physical CPU, one active binding, one immutable CoreImage entry.
//! No service code may access these scheduler and admission records.
mod admission;
pub(super) mod call;
pub(super) mod direct;
mod entry;
mod handoff;
mod host;
mod rescue;
mod wait;
use crate::{
    machine,
    platform::{INITIAL, fail, log},
};
use core::{
    arch::{asm, global_asm},
    sync::atomic::{AtomicBool, AtomicPtr, Ordering},
};
use glenda_core::{
    boot::{BootInfo, Memory},
    carrier::{Caller, Carrier, Instance},
    cspace::{AGAIN, BUSY, REVOKED, STALE},
    invoke::{ADMIN, BAD_HANDLE, DENIED, INVOKE, NO_CALL, Reply, Request, SPACE, UNSUPPORTED},
};
pub(crate) use host::STACK_BYTES;
use host::{Backend, Reservation};
use spin::Mutex;

#[cfg(target_arch = "aarch64")]
global_asm!(include_str!("carrier/aarch64.S"));
#[cfg(target_arch = "loongarch64")]
global_asm!(include_str!("carrier/loongarch64.S"));
#[cfg(target_arch = "riscv64")]
global_asm!(include_str!("carrier/riscv64.S"));
#[cfg(target_arch = "x86_64")]
global_asm!(include_str!("carrier/x86_64.S"));

#[unsafe(no_mangle)]
static mut glenda_native_saved_sp: u64 = 0;

unsafe extern "C" {
    fn glenda_invoke();
    fn glenda_native_start();
    fn glenda_native_enter(sp: u64, tls: u64, args: *const u64, resume: u64);
    fn glenda_native_pause(slot: *mut u64);
    fn glenda_native_leave() -> !;
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);
// The boot CPU lends one synchronous job only while the old stack is
// resident. Neither the address nor the callback comes from a service.
static RECEIVE: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());
static THREAD: Mutex<Option<Worker>> = Mutex::new(None);
const USER_CONTEXT: [u64; 5] = [0x520, 0x529, 0x52b, 0x52c, 0x52d];

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Chain,
    Rival,
    Sender,
    Receiver,
    Policy,
    Scan,
    Wait,
    Exit,
    Revoke,
    Expire,
}

struct Worker {
    thread: Carrier,
    host: Backend,
    mode: Mode,
    effective: u64,
    observed: bool,
    stop: handoff::Stop,
    progress: wait::Pending,
    old: Option<Instance>,
    start: u64,
    used: u64,
    elapsed: u64,
    allowance: u64,
    first: Option<admission::Stamp>,
    armed_at: u64,
    irq_count: u64,
    irq_gap: u64,
}

#[track_caller]
fn require(ok: bool) {
    if !ok {
        log(format_args!(
            "GLENDA:CARRIER_INVARIANT line={}",
            core::panic::Location::caller().line()
        ));
        fail("native carrier");
    }
}

pub(super) fn tls() -> u64 {
    // SAFETY: Privileged read of the current thread register.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        {
            let (lo, hi): (u32, u32);
            asm!("rdmsr",in("ecx")0xc0000100u32,out("eax")lo,out("edx")hi,options(nostack));
            u64::from(lo) | (u64::from(hi) << 32)
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            let value: u64;
            #[cfg(target_arch = "aarch64")]
            asm!("mrs {}, tpidr_el0",out(reg)value,options(nostack));
            #[cfg(target_arch = "riscv64")]
            asm!("mv {}, tp",out(reg)value,options(nostack));
            #[cfg(target_arch = "loongarch64")]
            asm!("move {}, $tp",out(reg)value,options(nostack));
            value
        }
    }
}

fn word(base: u64, offset: u64) -> u64 {
    // SAFETY: Called only for checked, aligned fields of the current
    // resident window and private data Frame while the binding is pinned.
    unsafe { ((base + offset) as *const u64).read_volatile() }
}

impl Worker {
    fn timeout(&self, now: u64) -> ! {
        log(format_args!(
            "GLENDA:CARRIER_TIMEOUT principal={} used={} limit={} wall={}",
            self.host.r.id.principal,
            self.used,
            self.allowance,
            now >= self.host.deadline
        ));
        log(format_args!(
            "GLENDA:CARRIER_CLOCK auth={} first_end={} late={} arm={} irqs={} irq_gap={} now={}",
            self.host.authorized_at,
            self.first.map_or(0, |s| s.end),
            self.first.map_or(0, |s| s.overdue),
            self.armed_at,
            self.irq_count,
            self.irq_gap,
            now
        ));
        fail("native time limit")
    }

    fn rearm(&mut self, now: u64) {
        let (now, limit) = match self.host.reserve.as_mut() {
            Some(e) => e.open(now, self.host.deadline),
            None => (now, u64::MAX),
        };
        self.start = now;
        let end = now.checked_add(self.allowance - self.used).unwrap();
        crate::preempt::arm_nested(end.min(self.host.deadline).min(limit));
    }

    fn charge(&mut self, now: u64) {
        if let Some(e) = self.host.reserve.as_mut() {
            e.charge(now, now.checked_sub(self.start).unwrap());
        }
        self.elapsed = now.checked_sub(self.host.authorized_at).unwrap();
        self.used = self
            .used
            .checked_add(now.checked_sub(self.start).unwrap())
            .unwrap();
    }

    fn management(&mut self, req: Request) -> Reply {
        let s = INITIAL.lock();
        let caller = Caller {
            space: &s,
            space_oid: SPACE,
            principal: 1,
            first_root: true,
        };
        if matches!(req.method, 0x523 | 0x501 | 0x502) {
            return self.stop_request(&caller, req);
        }
        let result = match req.method {
            op if USER_CONTEXT.contains(&op) && req.handle == self.host.r.handles[0] => {
                self.thread.allow_user_context().and(Err(UNSUPPORTED))
            }
            op if USER_CONTEXT.contains(&op) && req.handle == glenda_core::invoke::SELF => {
                Err(DENIED)
            }
            0x418 if self.mode == Mode::Policy => self.reserve(&caller, req),
            0x40a => {
                // SAFETY: One bounded snapshot of the first subject's TX.
                let control =
                    unsafe { ((self.host.r.boot.tx() + 1024) as *const [u8; 1024]).read() };
                self.thread.register(
                    &caller,
                    req.handle,
                    req.args,
                    &control,
                    self.host.r.boot,
                    &mut self.host,
                )
            }
            0x521 if req.args == [0; 4] => {
                // SAFETY: The boot CPU owns the private RX writer mapping.
                let out = unsafe { &mut *((crate::platform::RX_WRITER + 1024) as *mut [u8; 1024]) };
                self.thread.query(&caller, req.handle, 0, out)
            }
            0x522 if req.args[1..] == [0; 3] => self
                .thread
                .ready(&caller, req.handle, req.args[0], &mut self.host)
                .map(|seq| (seq, 0)),
            _ => Err(UNSUPPORTED),
        };
        result.map_or_else(Reply::error, |(a, b)| Reply(0, a, b))
    }

    fn service(&mut self, req: Request) -> Option<Reply> {
        let h = &mut self.host;
        require(h.roots.0 == machine::root() && h.r.tls == tls() && !h.off_stack);
        // Nested modules must never inherit the root's private handles.
        if self.effective != h.r.id.principal {
            return Some(Reply::error(DENIED));
        }
        if self.mode == Mode::Wait
            && req.number == INVOKE
            && matches!(req.method, 7 | 0x407 | 0x502 | 0x503 | 0x702 | 0x703)
        {
            return Some(self.wait_request(req));
        }
        let local = h.local.as_ref().unwrap();
        let id = h.r.id;
        if req.number != INVOKE {
            return Some(Reply::error(NO_CALL));
        }
        let view = match local.lookup(req.handle) {
            Ok(v) => v,
            Err(e) => return Some(Reply::error(e)),
        };
        let caller = Caller {
            space: local,
            space_oid: h.r.views[1].oid,
            principal: id.principal,
            first_root: false,
        };
        let reply = match req.method {
            op if USER_CONTEXT.contains(&op) && req.handle == id.thread_h => Reply::error(
                self.thread
                    .allow_user_context()
                    .err()
                    .unwrap_or(UNSUPPORTED),
            ),
            1 if req.args == [0; 4] => Reply(0, view.ty as u64, view.rights),
            0x40a => {
                let local = h.local.take().unwrap();
                let caller = Caller {
                    space: &local,
                    space_oid: h.r.views[1].oid,
                    principal: id.principal,
                    first_root: false,
                };
                // SAFETY: This is the active binding's private TX.
                let control = unsafe { ((h.r.tx + 1024) as *const [u8; 1024]).read() };
                let result = self
                    .thread
                    .register(&caller, req.handle, req.args, &control, h.r.boot, h);
                h.local = Some(local);
                result.map_or_else(Reply::error, |(a, b)| Reply(0, a, b))
            }
            0x526 if req.handle == id.thread_h && req.args == [0; 4] => {
                // Only the owner of the current Thread can exit it. The
                // decision is taken from the protected running record.
                require(
                    matches!(
                        self.mode,
                        Mode::Exit
                            | Mode::Policy
                            | Mode::Wait
                            | Mode::Scan
                            | Mode::Sender
                            | Mode::Receiver
                            | Mode::Chain
                            | Mode::Rival
                    ) && self.observed,
                );
                let local = h.local.take().unwrap();
                let caller = Caller {
                    space: &local,
                    space_oid: h.r.views[1].oid,
                    principal: id.principal,
                    first_root: false,
                };
                self.old = Some(self.thread.exit(&caller, req.handle, 0, h).unwrap());
                h.local = Some(local);
                return None;
            }
            0x521 if req.handle == id.thread_h && req.args == [0; 4] => {
                // SAFETY: The current root maps the private RX writer alias.
                let out = unsafe { &mut *((crate::platform::RX_WRITER + 1024) as *mut [u8; 1024]) };
                let (state, seq) = self.thread.query(&caller, req.handle, 0, out).unwrap();
                require(state == 4 && seq == self.thread.instance().seq);
                if self.observed {
                    require(self.mode == Mode::Revoke);
                    self.revoke();
                    return None;
                }
                self.observed = true;
                Reply(0, state, seq)
            }
            _ => Reply::error(UNSUPPORTED),
        };
        Some(reply)
    }

    fn revoke(&mut self) {
        let r = &mut self.host.r;
        let mut initial = INITIAL.lock();
        let ticket = initial.revoke(1, r.handles[0]).unwrap();
        require(initial.lookup(r.handles[0]) == Err(REVOKED));
        require(initial.progress(1, ticket) == Err(AGAIN));
        r.ticket = Some(ticket);
        drop(initial);
        self.old = Some(self.thread.revoke(&mut self.host).unwrap());
    }

    fn fence_check(&mut self) {
        let old = self.old.unwrap();
        require(self.thread.activate(old, &mut self.host) == Err(STALE));
        require(self.thread.progress(old, &mut self.host) == Err(AGAIN));
    }
}

// The launch wrapper restores the first subject's SP and hardware TLS.
// No references, locks or temporary slices may be live across this exit.
fn leave() -> ! {
    machine::disable_preemption();
    crate::preempt::arm_nested(u64::MAX);
    // SAFETY: This is the sole boot CPU and the entry frame is still live.
    unsafe { glenda_native_leave() }
}

/// Interrupts are masked on entry. Charge only time executing the subject,
/// excluding the first-subject replenishment wait in the timer handler.
pub(crate) fn budget(now: u64) -> bool {
    if !ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    {
        let mut state = THREAD.try_lock().unwrap();
        let w = state.as_mut().unwrap();
        if let Some(e) = w.host.reserve.as_mut() {
            e.interrupt();
        }
        w.charge(now);
        let resumed = machine::ticks();
        w.irq_count += 1;
        w.irq_gap += resumed.checked_sub(now).unwrap();
        if w.used < w.allowance && resumed < w.host.deadline {
            w.rearm(resumed);
            return true;
        }
        if w.mode == Mode::Chain && w.used >= w.allowance && resumed < w.host.deadline {
            drop(state);
            call::expired();
            return true;
        }
        if !w.observed || w.mode != Mode::Expire {
            w.timeout(resumed)
        }
        w.revoke();
        w.fence_check();
    }
    leave()
}

/// Returns None only when the first subject's ordinary dispatcher owns the
/// request. Never fall back to bootstrap authority while a carrier is active.
pub(crate) fn dispatch(req: Request) -> Option<Reply> {
    if req.number == INVOKE && req.method == 0x419 && !ACTIVE.load(Ordering::Acquire) {
        return entry::withdraw(req);
    }
    if !INSTALLED.load(Ordering::Acquire) {
        return None;
    }
    if !ACTIVE.load(Ordering::Acquire) {
        if req.number != INVOKE
            || !(matches!(req.method, 0x40a | 0x521 | 0x522 | 0x523 | 0x501 | 0x502)
                || USER_CONTEXT.contains(&req.method)
                || (req.method == 0x418
                    && THREAD
                        .lock()
                        .as_ref()
                        .is_some_and(|w| w.mode == Mode::Policy)))
        {
            return None;
        }
        return Some(THREAD.lock().as_mut().unwrap().management(req));
    }
    machine::disable_preemption();
    let reply = {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        if w.mode == Mode::Wait
            && req.number == INVOKE
            && (req.method == 0x501 || (req.method == 0x703 && req.args[2] != 0))
        {
            let result = w.poll(req);
            drop(state);
            if let Some(reply) = result {
                machine::enable_preemption();
                return Some(reply);
            }
            return Some(wait::park(req.args[0]));
        }
        let value = w.service(req);
        if value.is_none() {
            let now = machine::ticks();
            w.charge(now);
            if w.used >= w.allowance || now >= w.host.deadline {
                w.timeout(now)
            }
            w.fence_check();
        }
        value
    };
    if reply.is_none() {
        leave();
    }
    machine::enable_preemption();
    reply
}

#[unsafe(no_mangle)]
extern "C" fn glenda_native_body(thread: u64, space: u64, tx: u64, rx: u64, sp: u64) -> ! {
    let (identity, mode, oid) = {
        let state = THREAD.lock();
        let w = state.as_ref().unwrap();
        let r = &w.host.r;
        let entry = w.host.entry.unwrap();
        require(
            [thread, space, tx, rx] == entry.args
                && sp == entry.sp
                && tls() == entry.tls
                && word(tls(), 0) == r.id.principal
                && word(rx, 0) == 0x1_31525147
                && word(rx, 256) == 0x1_31545347
                && word(rx, 264) == thread
                && word(rx, 272) == space
                && word(rx, 280) == 0
                && word(rx, 288) == r.id.notify_h
                && word(rx, 296) == 0
                && word(rx, 312) == r.id.principal
                && word(rx, 328) == 0
                && word(rx, 376) == r.id.invoke_va
                && word(tx, 0) == 0,
        );
        (r.id, w.mode, r.views[0].oid)
    };
    // SAFETY: The service alone can write its TX and TLS pages. Both are
    // checked again by the boot owner after control has left this stack.
    unsafe {
        ((tls() + 8) as *mut u64).write_volatile(identity.principal);
        ((tx + 1024) as *mut u64).write_volatile(identity.principal);
    }
    machine::enable_preemption();
    let call = |h, m| machine::invoke(identity.invoke_va, INVOKE, h, m, [0; 4]);
    require(call(thread, 1) == Reply(0, 5, 1 | 4096 | 8192));
    require(call(ADMIN, 1) == Reply::error(BAD_HANDLE));
    require(call(space, 0x40a) == Reply::error(DENIED));
    for op in USER_CONTEXT {
        require(call(thread, op) == Reply::error(DENIED));
    }
    let Reply(0, 4, seq) = call(thread, 0x521) else {
        fail("native state");
    };
    require(
        word(rx, 1024) == 0x1_31434947
            && word(rx, 1056) == oid
            && word(rx, 1064) == 4
            && word(rx, 1072) == seq,
    );
    match mode {
        Mode::Rival => {
            crate::leaf::chain::compete(self::call::Root::capture());
            let _ = call(thread, 0x526);
            fail("native rival returned")
        }
        Mode::Chain => {
            crate::leaf::chain::execute(self::call::Root::capture());
            let _ = call(thread, 0x526);
            fail("native chain returned")
        }
        Mode::Sender | Mode::Receiver => {
            let image = direct::image();
            crate::leaf::direct_receive(&image, mode == Mode::Sender, sp, tls());
            let _ = call(thread, 0x526);
            fail("native dispatch returned")
        }
        Mode::Wait => wait::service(identity),
        Mode::Policy => {
            rescue::serve();
            let _ = call(thread, 0x526);
            fail("policy exit")
        }
        Mode::Exit | Mode::Scan => {
            let job = RECEIVE.swap(core::ptr::null_mut(), Ordering::AcqRel);
            if !job.is_null() {
                // SAFETY: exercise lent the verified job exclusively, between
                // launch and return on this CPU. No binding survives this call.
                let job = unsafe { &mut *job.cast::<crate::leaf::ReceiveJob<'_>>() };
                let owner = if mode == Mode::Scan {
                    require(rescue::paused());
                    job.scan_stopped();
                    false
                } else {
                    require(!rescue::paused());
                    job.execute(identity.principal, sp, tls())
                };
                if owner {
                    // No borrow of the boot job survives the checkpoint.
                    require(crate::leaf::settle(identity.principal, handoff::pause) == 42);
                    let resumed = RECEIVE.swap(core::ptr::null_mut(), Ordering::AcqRel);
                    require(!resumed.is_null());
                    // SAFETY: receive lent the job anew for this activation.
                    // Never reuse the reference from before the checkpoint.
                    let resumed = unsafe { &mut *resumed.cast::<crate::leaf::ReceiveJob<'_>>() };
                    resumed.acknowledged(identity.principal);
                }
            }
            let _ = call(thread, 0x526);
            fail("native exit returned")
        }
        Mode::Revoke => {
            let _ = call(thread, 0x521);
            fail("revoked service resumed")
        }
        Mode::Expire => loop {
            core::hint::spin_loop()
        },
    }
}

fn exercise(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
    mode: Mode,
    ordinal: u64,
    job: Option<&mut crate::leaf::ReceiveJob<'_>>,
) -> Result<Option<u64>, i64> {
    install(
        boot,
        pool,
        low,
        ram,
        mode,
        ordinal,
        job.as_deref().map(|j| j.image()),
    )?;
    launch(job)
}

fn install(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
    mode: Mode,
    ordinal: u64,
    image: Option<glenda_module::Image>,
) -> Result<(), i64> {
    let reservation = Reservation::new(boot, pool, low, ram, ordinal)?;
    let h = reservation.handles[0];
    let thread = Carrier::new(reservation.views[0])?;
    let control = reservation.config();
    let gateway = reservation.id.invoke_va;
    let mut host = Backend::new(reservation, image);
    host.peer_image = matches!(mode, Mode::Receiver | Mode::Rival);
    host.chain = matches!(mode, Mode::Chain | Mode::Rival);
    let allowance_ns = host.allowance_ns();
    *THREAD.lock() = Some(Worker {
        effective: host.r.id.principal,
        thread,
        host,
        mode,
        observed: false,
        stop: handoff::Stop::default(),
        progress: wait::Pending::default(),
        old: None,
        start: 0,
        used: 0,
        elapsed: 0,
        first: None,
        armed_at: 0,
        irq_count: 0,
        irq_gap: 0,
        allowance: (u128::from(boot.clock_hz()) * u128::from(allowance_ns)).div_ceil(1_000_000_000)
            as u64,
    });
    INSTALLED.store(true, Ordering::Release);
    let call = |handle, method, args| machine::invoke(gateway, INVOKE, handle, method, args);
    let Reply(0, 0, seq) = call(h, 0x521, [0; 4]) else {
        fail("native query");
    };
    // SAFETY: The boot owner has exclusive access to its contiguous TX.
    let original = unsafe {
        let p = (boot.tx() + 1024) as *mut [u8; 1024];
        p.replace(control)
    };
    let register = || call(ADMIN, 0x40a, [h, seq, 0, 0]);
    require(call(SPACE, 0x40a, [h, seq, 0, 0]) == Reply::error(DENIED));
    // SAFETY: The boot owner mutates only the stack VA in its TX snapshot.
    unsafe {
        let stack = (boot.tx() + 1024 + 120) as *mut u64;
        let base = stack.replace(word(boot.tx() + 1024, 96));
        require(register() == Reply::error(BUSY));
        stack.write(base);
    }
    require(call(h, 0x521, [0; 4]) == Reply(0, 0, seq));
    let Reply(0, next, 1) = register() else {
        fail("native register");
    };
    require(register() == Reply::error(STALE));
    // SAFETY: Both synchronous registration calls have consumed the snapshot.
    unsafe {
        ((boot.tx() + 1024) as *mut [u8; 1024]).write(original);
    }
    for op in USER_CONTEXT {
        for target in [h, glenda_core::invoke::SELF] {
            require(call(target, op, [0; 4]) == Reply::error(DENIED));
        }
    }
    require(call(h, 0x521, [0; 4]) == Reply(0, 1, next));
    require(call(h, 0x522, [next, 0, 0, 0]) == Reply(0, next + 1, 0));
    Ok(())
}

/// Both callers run on the masked boot CPU, off the service stack, after
/// releasing THREAD and any ready-slot guards. Only a real IRQ can
/// acknowledge a pending vector. Charge all overrun to the old window.
fn initial_window() -> Result<admission::Stamp, i64> {
    require(!ACTIVE.load(Ordering::Acquire));
    admission::sample(crate::preempt::first_sample, || {
        #[cfg(target_arch = "x86_64")]
        if crate::preempt::settle_due_first() {
            return;
        }
        machine::enable_preemption();
        core::hint::spin_loop();
        machine::disable_preemption();
    })
    .ok_or_else(|| {
        let (now, end) = crate::preempt::first_sample().unwrap_or_default();
        log(format_args!("GLENDA:CARRIER_WINDOW now={now} end={end}"));
        AGAIN
    })
}

fn authorize(w: &mut Worker, first: Option<admission::Stamp>) -> Result<Instance, i64> {
    require(first.is_some() == (w.stop.saved == 0 && !matches!(w.mode, Mode::Wait | Mode::Policy)));
    w.first = first;
    require(!rescue::paused() || matches!(w.mode, Mode::Policy | Mode::Scan));
    let ready = w.thread.instance();
    require(w.thread.activate(ready, &mut w.host) == Err(STALE));
    require(w.thread.permit(ready, &mut w.host) == Err(DENIED));
    if w.mode == Mode::Policy {
        require(w.host.authorize(ready) == Err(DENIED));
        w.host.reserve.as_mut().ok_or(DENIED)?.claim(&w.thread)?;
        w.host.authorize_reserve(ready)?;
        require(w.host.authorize(ready) == Err(DENIED));
    } else {
        w.host.authorize_at(ready, first)?;
        require(w.host.authorize(ready) == Err(STALE));
    }
    if w.mode == Mode::Wait {
        let limit = *w.progress.cutoff.get_or_insert(w.host.deadline);
        w.host.deadline = w.host.deadline.min(limit);
    }
    w.thread.permit(ready, &mut w.host)
}

fn launch(job: Option<&mut crate::leaf::ReceiveJob<'_>>) -> Result<Option<u64>, i64> {
    launch_from(job, None)
}

fn launch_from(
    job: Option<&mut crate::leaf::ReceiveJob<'_>>,
    queued: Option<&mut Option<Instance>>,
) -> Result<Option<u64>, i64> {
    let previous = tls();
    machine::disable_preemption();
    let fresh = queued.is_none() && {
        let state = THREAD.lock();
        let w = state.as_ref().unwrap();
        w.stop.saved == 0 && !matches!(w.mode, Mode::Wait | Mode::Policy)
    };
    let first = fresh.then(initial_window).transpose()?;
    let (entry, roots, mode, resume, seq) = {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        require(!rescue::paused() || matches!(w.mode, Mode::Policy | Mode::Scan));
        let allowed = match &queued {
            None => authorize(w, first)?,
            Some(slot) => {
                require(job.is_some() && matches!(w.mode, Mode::Exit | Mode::Scan));
                (**slot).ok_or(STALE)?
            }
        };
        w.thread.activate(allowed, &mut w.host)?;
        if let Some(slot) = queued {
            require(slot.take() == Some(allowed));
        }
        if w.mode == Mode::Chain && w.stop.saved == 0 {
            crate::leaf::chain::register(call::Root::snapshot(w), w.host.local.as_mut().unwrap());
        }
        if w.mode == Mode::Rival && w.stop.saved == 0 {
            let state = handoff::PARKED.lock();
            let first = state.as_ref().unwrap();
            require(
                first.mode == Mode::Chain
                    && first.host.off_stack
                    && first.host.roots.0 != w.host.roots.0
                    && first.host.r.stack != w.host.r.stack
                    && first.host.r.tls != w.host.r.tls
                    && first.host.r.ram != w.host.r.ram,
            );
            crate::leaf::chain::register_contender(&w.thread, w.host.local.as_mut().unwrap());
        }
        w.host.off_stack = false;
        w.used = 0;
        let resume = core::mem::take(&mut w.stop.saved);
        (
            w.host.entry.unwrap(),
            w.host.roots,
            w.mode,
            resume,
            w.thread.instance().seq,
        )
    };
    machine::activate(roots.0, roots.1);
    {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        if let Some(e) = w.host.reserve.as_mut() {
            e.switch(w.thread.instance());
        }
        w.irq_count = 0;
        w.irq_gap = 0;
        w.rearm(machine::ticks());
        w.armed_at = w.start;
    }
    if let Some(job) = job {
        require(matches!(mode, Mode::Exit | Mode::Scan));
        let p = core::ptr::from_mut(job).cast();
        require(RECEIVE.swap(p, Ordering::AcqRel).is_null());
    }
    ACTIVE.store(true, Ordering::Release);
    // SAFETY: The entry PC was checked to be the immutable assembly label.
    // All launch pages and the dormant boot stack remain resident. Only the
    // masked exit path may resume this exact invocation.
    unsafe {
        glenda_native_enter(entry.sp, entry.tls, entry.args.as_ptr(), resume);
    }
    ACTIVE.store(false, Ordering::Release);
    require(RECEIVE.load(Ordering::Acquire).is_null());
    let (paused, timing, record) = {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        require(w.observed && previous == tls() && machine::root() == w.host.roots.0);
        machine::activate(w.host.r.old_root, w.host.r.old_low);
        let paused = w.stop.message.is_some();
        if paused {
            handoff::capture(w);
        }
        let timing = (w.host.image_active()
            || mode == Mode::Scan
            || (mode == Mode::Wait && !paused))
            .then(|| {
                let r = &w.host.r;
                let ns = |ticks: u64| {
                    (u128::from(ticks) * 1_000_000_000 / u128::from(r.boot.clock_hz())) as u64
                };
                (r.id.principal, ns(w.used), ns(w.elapsed))
            });
        let record = w
            .host
            .reserve
            .as_mut()
            .map(|e| e.finish(w.used, w.host.r.boot.clock_hz()));
        (paused, timing, record)
    };
    let blocked = (paused && mode == Mode::Wait).then(wait::capture);
    machine::enable_preemption();
    if let Some(r) = record {
        r.emit();
    }
    if mode == Mode::Wait && !paused {
        wait::emit();
    }
    if let Some((principal, used, wall)) = timing {
        log(format_args!(
            "GLENDA:NATIVE_SLICE principal={principal} seq={seq} run_ns={used} wall_ns={wall}"
        ));
    }
    if blocked.is_some() {
        return Ok(blocked);
    }
    if paused {
        return Ok(Some(handoff::stop()));
    }
    let mut w = THREAD.lock().take().unwrap();
    INSTALLED.store(false, Ordering::Release);
    let r = &w.host.r;
    let data = machine::DIRECT + r.ram + STACK_BYTES;
    require(word(data, 8) == r.id.principal && word(data + 4096, 1024) == r.id.principal);
    w.host.off_stack = true;
    let old = w.old.unwrap();
    require(w.thread.progress(old, &mut w.host) == Ok((0, 0)));
    require(w.thread.progress(old, &mut w.host) == Err(STALE));
    if resume != 0 {
        require(w.stop.charge.is_some() && w.stop.reply.is_none());
    }
    require(
        w.thread.allow_user_context() == Err(DENIED)
            && w.used > 0
            && w.thread.instance().cpu == u64::MAX,
    );
    require(w.host.entry.is_none() && w.host.local.is_none() && w.host.roots == (0, 0));
    if let Some(e) = w.host.reserve.take() {
        e.retire(w.host.r, &w.thread)?;
    } else {
        w.host.r.release()?;
    }
    Ok(None)
}

pub(super) fn run(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
) -> Result<(), &'static str> {
    for (i, mode) in [Mode::Exit, Mode::Revoke, Mode::Expire]
        .into_iter()
        .enumerate()
    {
        exercise(boot, pool, low, ram, mode, i as u64, None).map_err(|_| "native registration")?;
        let event = match mode {
            Mode::Exit => "EXIT",
            Mode::Revoke => "REVOKE",
            Mode::Expire => "EXPIRE",
            Mode::Sender
            | Mode::Receiver
            | Mode::Chain
            | Mode::Rival
            | Mode::Policy
            | Mode::Scan
            | Mode::Wait => unreachable!(),
        };
        log(format_args!("GLENDA:NATIVE_{event} tls=1 drained=1"));
    }
    wait::run(boot, pool, low, ram).map_err(|_| "progress wait")
}

pub(super) fn receive(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
    job: &mut crate::leaf::ReceiveJob<'_>,
) -> Result<(), &'static str> {
    if !job.keep_owner() {
        return rescue::run(boot, pool, low, ram, job).map_err(|_| "pause policy");
    }
    let half = pool.bytes / 2;
    let first = Memory {
        bytes: half,
        ..pool
    };
    let second = Memory {
        va: pool.va + half,
        pa: pool.pa + half,
        bytes: half,
        ..pool
    };
    let message = exercise(boot, first, low, ram, Mode::Exit, 5, Some(job))
        .map_err(|_| "native owner")?
        .ok_or("missing stop")?;
    job.stopped(message);
    require(
        exercise(boot, second, low, ram, Mode::Exit, 6, Some(job))
            .map_err(|_| "native peer")?
            .is_none(),
    );
    let value = job.result();
    let p = core::ptr::from_mut(job).cast();
    require(RECEIVE.swap(p, Ordering::AcqRel).is_null());
    let restored = handoff::resume(value);
    let unused = RECEIVE.swap(core::ptr::null_mut(), Ordering::AcqRel);
    restored.map_err(|_| "native restore")?;
    require(unused.is_null());
    log(format_args!(
        "GLENDA:NATIVE_OWNER resumed=1 tls=1 replies=1 ack=1 drained=2"
    ));
    Ok(())
}
