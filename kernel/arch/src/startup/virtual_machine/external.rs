//! Dedicated domain-1 root for the approved EL0 Mach probe. The kernel
//! supplies a tiny position-independent test program. The port supplies
//! two freshly cleared pages, never the host stack or its registered TLS.
use super::*;
use crate::{
    paging::USER,
    tasks::{self, Frame, Trap},
};
use glenda_core::{
    carrier::external::{Cpu, External, Layout},
    cspace::{AGAIN, STALE},
    invoke::{INVOKE, Reply, Request},
};

const CODE: u64 = 0x400000;
const STACK: u64 = 0x403000;
const TLS: u64 = 0x401000;
const SP: u64 = STACK + PAGE - 16;
const TX: u64 = 0x500000;
const ENDPOINT: u64 = 0x41;

fn registered_page(b: &Binding, cfg: &Config, tables: &Tables, va: u64) -> Result<u64> {
    let [base, bytes] = b.cfg.data;
    if va % PAGE != 0 || va < base || va > base + bytes - PAGE || va == b.cfg.tls & !(PAGE - 1) {
        return Err("external page outside trusted data");
    }
    let pa = cfg.ram_pa + (va - HOSTED);
    if tables
        .lookup(tables.root, va)
        .map_err(|_| "external registered page")?
        .0
        != machine::leaf(pa, 3, 0, false)
    {
        return Err("external backing mismatch");
    }
    // SAFETY: The halted carrier owns this page and no EL0 mapping exists.
    if unsafe { core::slice::from_raw_parts(va as *const u8, PAGE as usize) }
        .iter()
        .any(|&v| v != 0)
    {
        return Err("nonempty external page");
    }
    Ok(pa)
}

fn service<T>(b: &mut Binding, work: impl FnOnce(&Hosted) -> Result<T>) -> Result<T> {
    b.carrier
        .enter(&INITIAL.lock())
        .map_err(|_| "fault handler enter")?;
    let result = work(&b.carrier);
    b.carrier
        .leave(&INITIAL.lock())
        .map_err(|_| "fault handler leave")?;
    result
}

pub(super) fn exercise(
    boot: &BootInfo<'_>,
    b: &mut Binding,
    cfg: &Config,
    tables: &mut Tables,
    account: &mut hosted::Account,
    monitor: &mut hosted_runner::Runner<'_>,
    frame: &mut [u64; 16],
    move_user: bool,
    management: &mut manager::Manager,
) -> Result<()> {
    if frame[1] != STACK
        || frame[3] != TLS
        || frame[0] == frame[2]
        || account.inside == 0
        || b.roles[0][1] != ENDPOINT
    {
        return Err("external layout or missing preemption");
    }
    let stack = registered_page(b, cfg, tables, frame[0])?;
    let tls = registered_page(b, cfg, tables, frame[2])?;
    let root = tables.private_root()?;
    let win = b.window_bytes;
    if PAGE + 2 * win > BIG {
        return Err("external windows capacity");
    }
    let layout = Layout {
        root,
        code: CODE,
        stack: STACK,
        tls: TLS,
        tx: TX,
        rx: TX + win,
    };
    let pa = b.user_pa;
    let direct = machine::DIRECT + pa;
    unsafe extern "C" {
        fn glenda_khi_app();
        fn glenda_khi_app_end();
    }
    let start = glenda_khi_app as *const () as u64;
    let len = (glenda_khi_app_end as *const () as u64)
        .checked_sub(start)
        .filter(|n| *n == 88)
        .ok_or("external code")?;
    // SAFETY: The assembler labels delimit the entire trusted probe.
    // Staging is zeroed private RAM. No executable alias exists yet.
    unsafe {
        core::ptr::copy_nonoverlapping(start as *const u8, direct as *mut u8, len as usize);
    }
    machine::publish_code(direct, PAGE);
    // SAFETY: This fresh RX window is disjoint from the code and TX.
    let rx =
        unsafe { core::slice::from_raw_parts_mut((direct + PAGE + win) as *mut u8, win as usize) };
    let route = b.route.take().ok_or("external route consumed")?;
    // B is an independent signed EL0 scheduling probe. Its entire
    // program is the exit trap at the end of the approved assembly.
    let other = if move_user {
        let offset = PAGE + 2 * win;
        if offset + 3 * PAGE + 2 * win > BIG {
            return Err("second thread window capacity");
        }
        let base = pa + offset;
        let direct = machine::DIRECT + base;
        // SAFETY: this disjoint interval is part of the private staging
        // block, before the direct alias is withdrawn.
        let rx = unsafe {
            core::ptr::write_bytes(direct as *mut u8, 0, (3 * PAGE + 2 * win) as usize);
            core::ptr::copy_nonoverlapping((start + len - 12) as *const u8, direct as *mut u8, 12);
            core::slice::from_raw_parts_mut((direct + 3 * PAGE + win) as *mut u8, win as usize)
        };
        machine::publish_code(direct, PAGE);
        let root = tables.private_root()?;
        let other_route = route
            .extra_sender()
            .map_err(|_| "external shared endpoint")?;
        let other = service(b, |owner| {
            External::configure(
                boot,
                owner,
                other_route,
                Layout { root, ..layout },
                [0x42, 0, 0, 0],
                SP,
                rx,
            )
            .map_err(|_| "0520 secondary task")
        })?;
        let pages = [
            (CODE, base, PAGE, 5),
            (STACK, base + PAGE, PAGE, 3),
            (TLS, base + 2 * PAGE, PAGE, 3),
            (TX, base + 3 * PAGE, win, 3),
            (TX + win, base + 3 * PAGE + win, win, 1),
        ];
        Some((other, root, pages))
    } else {
        None
    };
    let mut user = service(b, |owner| {
        External::configure(boot, owner, route, layout, [SP - 8, 0, 0, 0], SP, rx)
            .map_err(|_| "0520 external thread")
    })?;
    tables.withdraw_ram(pa)?;
    let pages = [
        (CODE, pa, PAGE, 5),
        (STACK, stack, PAGE, 3),
        (TLS, tls, PAGE, 3),
        (TX, pa + PAGE, win, 3),
        (TX + win, pa + PAGE + win, win, 1),
    ];
    for (v, p, len, f) in pages {
        tables.map(root, v, p, len, USER | f, 0)?;
    }
    user.ready(1).map_err(|_| "0522 external ready")?;
    let mut other = other;
    if let Some((task, other_root, pages)) = &mut other {
        for (v, p, len, f) in *pages {
            tables.map(*other_root, v, p, len, USER | f, 0)?;
        }
        task.ready(1).map_err(|_| "0522 secondary task")?;
    }
    let ran = execute(
        boot,
        b,
        cfg,
        account,
        monitor,
        frame,
        &mut user,
        root,
        other.as_mut().map(|(task, r, _)| (task, *r)),
        management,
    );
    if let Some((_, other_root, pages)) = other {
        retire(tables, other_root, pages, win)?;
    }
    retire(tables, root, pages, win)?;

    let decisions = ran?;
    if !user.exited() {
        return Err("external still running");
    }
    frame[..13].fill(0);
    frame[0] = 0x103;
    log(format_args!(
        "GLENDA:KHI work kick=4 again=3 status=3 stale=4 action=2,2,2,3"
    ));
    log(format_args!(
        "GLENDA:KHI EL0 mode=1 svc=4 resume=2,2,2,3 ext=520 decisions={decisions} root=retired"
    ));
    Ok(())
}

fn call(
    user: &mut External,
    owner: &Hosted,
    op: u64,
    args: [u64; 4],
    c: &mut [u8; 1024],
) -> Result<(u64, u64)> {
    let Reply(rc, x, y) = user.invoke(
        owner,
        Request {
            number: INVOKE,
            handle: ENDPOINT,
            method: op,
            args,
        },
        c,
    );
    if rc != 0 {
        log(format_args!("external {op:x} status={rc}"));
        return Err("external operation");
    }
    Ok((x, y))
}

// Only the authenticated bridge constructs subjects. The policy
// receives actual Thread OIDs and the fixed 0610 receiver principal;
// no host address or CSpace handle is sent in the request.
struct Subject {
    thread: u64,
    task: u64,
    owner: u64,
}
impl Subject {
    fn register(m: &mut manager::Manager, u: &External, task: u64) -> Result<Self> {
        let (thread, owner) = u.scheduler_identity().map_err(|_| "scheduler identity")?;
        let s = Self {
            thread,
            task,
            owner,
        };
        s.call(m, 2, &[u.home()])?;
        Ok(s)
    }
    fn call(&self, m: &mut manager::Manager, op: u64, args: &[u64]) -> Result<[u64; 4]> {
        let mut request = [7, 3, self.thread, self.task, 0, 0, 0, 0];
        request[4..4 + args.len()].copy_from_slice(args);
        m.schedule(op, &request[..4 + args.len()])
    }
    fn permit(&self, m: &mut manager::Manager, cpu: u64) -> Result<u64> {
        let [id, 0, 0, 0] = self.call(m, 3, &[cpu])? else {
            return Err("worker permit shape");
        };
        if id == 0 {
            return Err("empty decision");
        }
        Ok(id)
    }
}
fn execute(
    boot: &BootInfo<'_>,
    b: &mut Binding,
    cfg: &Config,
    account: &mut hosted::Account,
    monitor: &mut hosted_runner::Runner<'_>,
    frame: &mut [u64; 16],
    user: &mut External,
    root: u64,
    mut peer: Option<(&mut External, u64)>,
    management: &mut manager::Manager,
) -> Result<u64> {
    let move_user = peer.is_some();
    management.schedule(1, &[7, 3, if move_user { 2 } else { 1 }])?;
    let plan = Subject::register(management, user, 1)?;
    let owner = plan.owner;
    let mut worker: Option<crate::smp::hosted::Worker> = None;
    let mut moved = 0;
    let mut events = 0;
    for _ in 1..=64 {
        let decision = plan.permit(management, user.home())?;
        let (mut cpu, state, reason) = if let Some(ap) = &worker {
            let space = INITIAL.lock();
            let cpu = user
                .run_moved(root, decision, 1, &space)
                .map_err(|_| "external moved permit")?;
            let mut state = unpack(&cpu);
            // SAFETY: This single-use decision belongs to the AP, the
            // inactive source and locked SCHED prevent concurrent use.
            let trap = unsafe { ap.run(root, &mut state) };
            moved += 1;
            (cpu, state, trap)
        } else {
            let cpu = user.run(root, decision).map_err(|_| "external permit")?;
            let mut state = unpack(&cpu);
            machine::arm_timer(machine::ticks() + boot.clock_hz().div_ceil(1000))?;
            // SAFETY: Only the non-global user pages mapped above are reachable.
            // IRQs are masked on the scheduler and only the timer is armed.
            let trap = unsafe { tasks::run(&mut state, root) };
            machine::stop_timer()?;
            (cpu, state, trap)
        };
        let svc = match reason {
            Trap::Exception { cause, .. } if cause >> 26 == 0x15 && cause & 0xffff == 0x80 => true,
            Trap::Timer => false,
            _ => return Err("unexpected external exception"),
        };
        pack(&state, &mut cpu);
        user.save(decision, cpu, svc)
            .map_err(|_| "external state")?;
        if !svc {
            plan.call(management, 4, &[decision, 0, 0, 0])?;
            continue;
        }
        let mut control = [0u8; 1024];
        let mut ctx = [0; 44];
        let (id, work) = service(b, |owner| {
            let mut issue = |op, args| call(user, owner, op, args, &mut control);
            let (id, work) = issue(0x610, [0; 4])?;
            if issue(0x614, [id, 0, 0, 0])? != (work, 1)
                || issue(0x612, [id, 0, 520, 0])? != (520, 520)
                || issue(0x611, [id, 0, 0, 0])? != (work, 0)
            {
                return Err("external state read");
            }
            for (i, v) in ctx.iter_mut().enumerate() {
                *v = u64::from_le_bytes(control[32 + i * 8..40 + i * 8].try_into().unwrap());
            }
            Ok((id, work))
        })?;
        plan.call(management, 4, &[decision, owner, id, work])?;
        if let Some((other, other_root)) = peer.take() {
            run_peer(b, user, id, other, other_root, boot.clock_hz(), management)?;
        }
        frame[..8].copy_from_slice(&[
            0x101,
            ctx[8 + 16],
            ctx[8],
            ctx[9],
            ctx[2],
            ctx[1] - 4,
            work,
            ctx[10],
        ]);
        let status = monitor.activate(account, |a| {
            a.call(boot, b, frame, machine::DIRECT + cfg.ram_pa, cfg.arg1)
        })?;
        let resume = events < 3;
        if status != 0x102 || frame[3] != work || frame[0] != if resume { 2 } else { 3 } {
            log(format_args!(
                "external handler status={} action={}",
                status as i64, frame[0]
            ));
            return Err("external handler reply");
        }
        if frame[0] == 2 {
            control[8..12].copy_from_slice(&0x613u32.to_le_bytes());
            control[96..104].copy_from_slice(&frame[1].to_le_bytes());
            control[104..112].copy_from_slice(&frame[2].to_le_bytes());
        }
        // Publish another wake after the Mach result has been produced.
        // Keep that result in private memory across FaultStatus; no
        // guest work, memory writes or user syscalls may be replayed.
        if resume {
            plan.call(management, 5, &[owner, id, id])?;
        } else {
            management.schedule(13, &[7, 3])?;
        }
        let result = if resume { id } else { 0 };
        if plan.call(management, 6, &[owner, id])? != [0, work, result, frame[0]] {
            return Err("worker resume mismatch");
        }
        let stop = if move_user && events == 0 {
            let t = user
                .request_stop(user.sequence())
                .map_err(|_| "0523 request")?;
            if user.finish_transfer(t, &INITIAL.lock()).err() != Some(AGAIN) {
                return Err("external stop bypassed pending fault");
            }
            Some(t)
        } else {
            None
        };
        let current = user.kick().map_err(|_| "external kick")?;
        if current != work.checked_add(1).ok_or("external work wrap")? {
            return Err("external work sequence");
        }
        service(b, |owner| {
            let request = Request {
                number: INVOKE,
                handle: ENDPOINT,
                method: 0x613,
                args: [id, frame[0], 0, work],
            };
            let Reply(rc, seq, more) = user.invoke(owner, request, &mut control);
            if resume {
                if (rc, seq, more) != (AGAIN, current, 0) {
                    return Err("external missed kick");
                }
            } else if (rc, seq, more) != (0, 0, 0) {
                return Err("external terminate after kick");
            }
            Ok(())
        })?;
        if resume {
            plan.call(management, 7, &[owner, id, current])?;
            let mut status = [0; 1024];
            if service(b, |h| call(user, h, 0x614, [id, 0, 0, 0], &mut status))? != (current, 1) {
                return Err("external status after kick");
            }
            plan.call(management, 8, &[owner, id, current])?;
            if plan.call(management, 6, &[owner, id])? != [0, current, result, 2] {
                return Err("worker status mismatch");
            }
            service(b, |h| {
                call(user, h, 0x613, [id, 2, 0, current], &mut control)
            })?;
        }
        plan.call(management, 9, &[owner, id])?;
        service(b, |owner| {
            // Reuse of the old fault is refused, including on termination.
            let Reply(rc, _, _) = user.invoke(
                owner,
                Request {
                    number: INVOKE,
                    handle: ENDPOINT,
                    method: 0x613,
                    args: [id, frame[0], 0, current],
                },
                &mut control,
            );
            if rc != STALE {
                return Err("external duplicate resume");
            }
            Ok(())
        })?;
        if let Some(t) = stop {
            let (seq, _) = user
                .finish_transfer(t, &INITIAL.lock())
                .map_err(|_| "0523 finish")?;
            plan.call(management, 10, &[])?;
            let first = INITIAL.lock();
            let t = user
                .move_stopped(seq, 1, &first, boot)
                .map_err(|_| "0524 move")?;
            let (seq, dst) = user.finish_transfer(t, &first).map_err(|_| "0524 finish")?;
            user.ready(seq).map_err(|_| "0522 moved ready")?;
            drop(first);
            plan.call(management, 11, &[0, dst])?;
            if user.run(root, decision + 1).is_ok() {
                return Err("source permit after move");
            }
            worker = Some(crate::smp::hosted::Worker::start(dst)?);
        }
        events += 1;
        if user.exited() {
            if move_user {
                if moved == 0 {
                    return Err("missing moved user");
                }
                drop(worker);
                log(format_args!(
                    "GLENDA:KHI external stop=0523 move=0524 source=0 target=1 denied=2 AP={moved} quiescent=1"
                ));
            }
            management.schedule(14, &[7, 3])?;
            return Ok(decision);
        }
    }
    Err("external budget exhausted")
}

fn unpack(cpu: &Cpu) -> Frame {
    let c = &cpu.context;
    let mut f = Frame::new(c[1], c[2]);
    f.tls = c[3];
    f.flags = c[5];
    f.regs[..31].copy_from_slice(&c[8..39]);
    f.fp.as_flattened_mut().copy_from_slice(&cpu.extended[..64]);
    f.fpsr = cpu.extended[64] as u32;
    f.fpcr = (cpu.extended[64] >> 32) as u32;
    f
}
fn pack(f: &Frame, cpu: &mut Cpu) {
    let c = &mut cpu.context;
    c[1] = f.pc;
    c[2] = f.sp();
    c[3] = f.tls;
    c[5] = f.flags;
    c[8..39].copy_from_slice(&f.regs[..31]);
    cpu.extended[..64].copy_from_slice(f.fp.as_flattened());
    cpu.extended[64] = u64::from(f.fpsr) | (u64::from(f.fpcr) << 32);
}

fn retire(
    tables: &mut Tables,
    root: u64,
    pages: [(u64, u64, u64, u32); 5],
    win: u64,
) -> Result<()> {
    // All entries return with the empty low root active. Withdraw every
    // leaf before recycling the private tables or resuming the owner.
    machine::retire_user(root, tables.low);
    for (v, p, len, f) in pages {
        for off in (0..len).step_by(PAGE as usize) {
            if tables
                .lookup(root, v + off)
                .map_err(|_| "external unmap walk")?
                .0
                != machine::leaf(p + off, USER | f, 0, false)
            {
                return Err("external unmap ownership");
            }
            tables
                .set_leaf(root, v + off, 0)
                .map_err(|_| "external unmap")?;
        }
    }
    machine::activate(tables.root, tables.low);
    tables
        .prune(root, machine::TOP, CODE, TX + 2 * win)
        .map_err(|_| "external prune")?;
    tables
        .recycle_root(root)
        .map_err(|_| "external root retirement")?;
    Ok(())
}

fn run_peer(
    b: &mut Binding,
    a: &mut External,
    original: u64,
    other: &mut External,
    root: u64,
    hz: u64,
    management: &mut manager::Manager,
) -> Result<()> {
    let plan = Subject::register(management, other, 2)?;
    for _ in 1..=64 {
        let decision = plan.permit(management, other.home())?;
        let mut cpu = other.run(root, decision).map_err(|_| "B permit")?;
        let mut f = unpack(&cpu);
        machine::arm_timer(machine::ticks() + hz.div_ceil(1000))?;
        // SAFETY: A is in Taken and has no execution permit. B owns
        // a different private root, stack, TLS and both control pages.
        let trap = unsafe { tasks::run(&mut f, root) };
        machine::stop_timer()?;
        let svc = match trap {
            Trap::Exception { cause, .. } if cause >> 26 == 0x15 && cause & 0xffff == 0x80 => true,
            Trap::Timer => false,
            _ => return Err("B unexpected exception"),
        };
        pack(&f, &mut cpu);
        other.save(decision, cpu, svc).map_err(|_| "B save")?;
        if !svc {
            plan.call(management, 4, &[decision, 0, 0, 0])?;
            continue;
        }
        if f.regs[0] != 0x42 || f.regs[16] != 0 || f.pc != CODE + 8 {
            return Err("B exit trap");
        }
        let mut c = [0; 1024];
        let (id, work) = service(b, |owner| call(other, owner, 0x610, [0; 4], &mut c))?;
        plan.call(management, 4, &[decision, plan.owner, id, work])?;
        service(b, |owner| {
            if id == original {
                return Err("B fault collision");
            }
            let mut wrong = |task: &mut External, fault| {
                task.invoke(
                    owner,
                    Request {
                        number: INVOKE,
                        handle: ENDPOINT,
                        method: 0x613,
                        args: [fault, 3, 0, work],
                    },
                    &mut c,
                )
                .0
            };
            if wrong(a, id) != STALE || wrong(other, original) != STALE {
                return Err("cross fault");
            }
            call(other, owner, 0x613, [id, 3, 0, work], &mut c)?;
            Ok(())
        })?;
        plan.call(management, 12, &[])?;
        if !other.exited() {
            return Err("B did not exit");
        }
        log(format_args!(
            "GLENDA:KHI EL0 A=taken B=exit roots=2 cross_fault=denied"
        ));
        return Ok(());
    }
    Err("B permit exhaustion")
}
