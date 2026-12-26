//! Dedicated domain-1 root for the approved EL0 timebase probe. The kernel
//! supplies a tiny position-independent test program. The port supplies
//! two freshly cleared pages, never the host stack or its registered TLS.
use super::*;
use crate::{
    paging::USER,
    tasks::{self, Frame, Trap},
};
use glenda_core::{
    carrier::external::{Cpu, External, Layout},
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
    frame: &mut [u64; 16],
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
        .filter(|n| *n == 28)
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
    let ran = execute(boot, b, cfg, account, frame, &mut user, root);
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
    let decisions = ran?;
    if !user.exited() {
        return Err("external still running");
    }
    frame[..13].fill(0);
    frame[0] = 0x103;
    log(format_args!(
        "GLENDA:KHI EL0 mode=1 svc=2 resume=2,3 ext=520 decisions={decisions} root=retired"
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

fn execute(
    boot: &BootInfo<'_>,
    b: &mut Binding,
    cfg: &Config,
    account: &mut hosted::Account,
    frame: &mut [u64; 16],
    user: &mut External,
    root: u64,
) -> Result<u64> {
    let mut events = 0;
    for decision in 1..=64 {
        let mut cpu = user.run(root, decision).map_err(|_| "external permit")?;
        let mut state = unpack(&cpu);
        machine::arm_timer(machine::ticks() + boot.clock_hz().div_ceil(1000))?;
        // SAFETY: Only the non-global user pages mapped above are reachable.
        // IRQs are masked on the scheduler and only the timer is armed.
        let reason = unsafe { tasks::run(&mut state, root) };
        machine::stop_timer()?;
        let svc = match reason {
            Trap::Exception { cause, .. } if cause >> 26 == 0x15 && cause & 0xffff == 0x80 => true,
            Trap::Timer => false,
            _ => return Err("unexpected external exception"),
        };
        pack(&state, &mut cpu);
        user.save(decision, cpu, svc)
            .map_err(|_| "external state")?;
        if !svc {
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
        frame[..7].copy_from_slice(&[0x101, ctx[8 + 16], ctx[8], ctx[9], ctx[2], ctx[1] - 4, work]);
        let status = account.call(boot, b, frame, machine::DIRECT + cfg.ram_pa, cfg.arg1)?;
        if status != 0x102 || frame[3] != work || frame[0] != 2 + events {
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
        service(b, |owner| {
            call(user, owner, 0x613, [id, frame[0], 0, work], &mut control)
        })?;
        events += 1;
        if user.exited() {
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
