use super::super::{acknowledge_timer, arm_timer, ticks};
use super::*;

fn core_result<T>(v: core::result::Result<T, i64>) -> Result<T> {
    v.map_err(|_| "VM1 root transition")
}

fn trap(cfg: Config, f: &Frame) -> Trap {
    if f.vector == 1 {
        return Trap::Budget;
    }
    let esr = f.esr;
    let gpa = ((f.hpfar & 0xff_ffff_fff0) << 8) | (f.far & 4095);
    if cfg.lazy()
        && gpa & !4095 == demand::GPA
        && matches!(esr >> 26, 0x20 | 0x24)
        && (4..=7).contains(&(esr & 63))
        && esr & (1 << 10) == 0
    {
        return Trap::Fault {
            gpa,
            access: if esr >> 26 == 0x20 {
                128
            } else if esr & 64 != 0 {
                64
            } else {
                32
            },
        };
    }
    match esr >> 26 {
        0x16 if esr & 0xffff == 0 => Trap::Hvc,
        0x01 => Trap::Wait {
            event: esr & 1 != 0,
        },
        0x24 if esr & (1 << 24) != 0
            && esr & (1 << 7 | 1 << 8 | 1 << 9 | 1 << 10) == 0
            && (4..=7).contains(&(esr & 63)) =>
        {
            let width = 1 << ((esr >> 22) & 3);
            let reg = (esr >> 16 & 31) as u8;
            if esr & 64 == 0 {
                Trap::Load {
                    gpa,
                    width,
                    reg,
                    signed: esr >> 21 & 1 != 0,
                    word: esr >> 15 & 1 == 0,
                }
            } else {
                Trap::Store {
                    gpa,
                    width,
                    value: f.x.get(reg as usize).copied().unwrap_or(0),
                }
            }
        }
        _ => Trap::Exception { address: None },
    }
}

struct Cpu {
    frame: Frame,
    generation: u64,
    online: bool,
    wait_exit: u64,
    idle_until: Option<u64>,
}
impl Cpu {
    fn new() -> Self {
        Self {
            frame: Frame::default(),
            generation: 1,
            online: false,
            wait_exit: 0,
            idle_until: None,
        }
    }
}

fn call(owner: &mut Domain, monitor: &mut impl Monitor, words: &mut [u64; 16]) -> Result<()> {
    core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
    let result = monitor.call(words, owner);
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
    result
}

fn mmio(
    owner: &mut Domain,
    monitor: &mut impl Monitor,
    id: u64,
    gpa: u64,
    width: u64,
    value: Option<u64>,
) -> Result<u64> {
    if (0x0800_0000..0x081a_0000).contains(&gpa) {
        return gic::mmio(&mut owner.vm, gpa, width, value);
    }
    let mut w = [0; 16];
    w[..5].copy_from_slice(&[
        1 + value.is_some() as u64,
        id,
        gpa,
        width,
        value.unwrap_or(0),
    ]);
    call(owner, monitor, &mut w)?;
    Ok(w[4])
}

#[derive(PartialEq)]
enum Power {
    Continue,
    Yield,
    Off,
    Shutdown,
    Reset,
}

fn psci(
    owner: &mut Domain,
    cpus: &mut [Cpu],
    cfg: Config,
    id: usize,
    monitor: &mut impl Monitor,
) -> Result<(Power, u64)> {
    let x = cpus[id].frame.x;
    let fid = x[0] as u32;
    let arg = |v: u64| {
        if fid >> 30 & 1 == 0 {
            v as u32 as u64
        } else {
            v
        }
    };
    let (a, b, c) = (arg(x[1]), arg(x[2]), arg(x[3]));
    let mut action = Power::Continue;
    let result = match fid {
        0x8400_0000 => 0x10000,
        0x8000_0000 => 0x10001,
        0x8400_000a if matches!(a,0x8400_0000..=0x8400_0004|0x8400_0008..=0x8400_000a|0xc400_0001|0xc400_0003|0xc400_0004|0x8000_0000|0x8000_0001) => {
            0
        }
        0x8400_0001 | 0xc400_0001 if a == 0 => {
            action = Power::Yield;
            0
        }
        0x8400_0001 | 0xc400_0001 => -2,
        0x8400_0002 => {
            action = Power::Off;
            0
        }
        0x8400_0003 | 0xc400_0003 => {
            if a >= cfg.cpu_count {
                -2
            } else if b & 3 != 0 || !(cfg.ram_gpa..cfg.ram_gpa + cfg.ram_bytes).contains(&b) {
                -9
            } else if cpus[a as usize].online {
                -4
            } else {
                let target = &mut cpus[a as usize];
                core_result(owner.reset(a, target.generation))?;
                target.generation = core_result(owner.configure(a, b, [c, 0]))?;
                target.frame = Frame::new(b, c);
                target.online = true;
                target.wait_exit = 0;
                target.idle_until = None;
                action = Power::Yield;
                0
            }
        }
        0x8400_0004 | 0xc400_0004 if b == 0 && a < cfg.cpu_count => {
            (!cpus[a as usize].online) as i64
        }
        0x8400_0004 | 0xc400_0004 if (1..=3).contains(&b) && a < cfg.cpu_count => 0,
        0x8400_0004 | 0xc400_0004 => -2,
        0x8400_0008 => {
            action = Power::Shutdown;
            0
        }
        0x8400_0009 => {
            action = Power::Reset;
            0
        }
        0xc600_4700..=0xc600_4703 if cfg.arg1 != 0 && x[0] == fid as u64 => {
            let mut w = [0; 16];
            w[0] = 4;
            w[1] = id as u64;
            w[2..10].copy_from_slice(&x[..8]);
            if fid == 0xc600_4701 {
                w[13] = owner.vm.virtual_count(ticks());
            }
            call(owner, monitor, &mut w)?;
            let mut values = core::array::from_fn::<_, 3, _>(|i| {
                [
                    glenda_core::hypervisor::reg_id(1, i as u32 + 1),
                    w[i + 3],
                    0,
                ]
            });
            let r = core_result(owner.runner(id as u64, cpus[id].generation))?;
            core_result(owner.vm.registers(r, true, &mut values, ticks()))?;
            action = match w[10] {
                0 => Power::Continue,
                1 => Power::Yield,
                2 => {
                    cpus[id].idle_until = Some(w[11]);
                    Power::Yield
                }
                3 => match w[11] {
                    1 => Power::Off,
                    2 => Power::Shutdown,
                    3 => Power::Reset,
                    4 => return Err("KHI guest reported fatal error"),
                    _ => return Err("KHI unknown Leave kind"),
                },
                _ => return Err("KHI action"),
            };
            w[2] as i64
        }
        _ => -1,
    };
    Ok((action, result as u64))
}

pub(super) fn boot(
    cfg: Config,
    monitor: &mut impl Monitor,
    hw: &hardware::Hardware,
    owner: &mut Domain,
) -> Result<Stop> {
    let links = monitor.links();
    let bells = links && cfg.arg1 == 0;
    core_result(owner.setup_links(cfg.arg1 == 0, links))?;
    // Audit every hardware leaf before authorizing the first VCPU entry.
    // KHI deliberately leaves the rest of its last four MiB inaccessible.
    let limit = if cfg.arg1 == 0 {
        cfg.ram_gpa + cfg.ram_bytes
    } else {
        cfg.arg0 + 6 * 4096
    };
    let mut gpa = cfg.ram_gpa;
    let oid = owner.vm.info()[0];
    // SAFETY: these private root pages are held through launch.
    unsafe { cfg.initialize(oid) };
    let mut count = 0;
    while gpa < limit {
        if cfg.lazy() && gpa == demand::GPA {
            gpa += 4096;
            continue;
        }
        // SAFETY: Hardware::prepare installed these pinned table pages.
        let (leaf, _) = unsafe { cfg.resolve(oid, gpa)? };
        core_result(owner.vm.check_leaf(leaf))?;
        if leaf.base != gpa || count == 1024 {
            return Err("VM1 root capacity");
        }
        count += 1;
        core_result(owner.vm.publish_version(count + 1))?;
        gpa += leaf.bytes;
    }
    if gpa != limit {
        return Err("VM1 partial mapping");
    }
    let mut report = Report {
        root: oid,
        host_mask: owner.vm.info()[8],
        ipa_leaves: count,
        ..Report::default()
    };
    let mut bank: [Cpu; 8] = core::array::from_fn(|_| Cpu::new());
    let cpus = &mut bank[..cfg.cpu_count as usize];
    for (i, cpu) in cpus.iter_mut().enumerate() {
        cpu.generation = core_result(owner.configure(i as u64, cfg.entry, [cfg.arg0, cfg.arg1]))?;
        cpu.frame = Frame::new(cfg.entry, cfg.arg0);
        cpu.frame.x[1] = cfg.arg1;
        cpu.online = i == 0;
    }
    if bells {
        let mut w = [0; 16];
        w[0] = 11;
        w[2] = oid;
        call(owner, monitor, &mut w)?;
    }
    core_result(owner.gate(1, 0))?;
    let epoch = ticks();
    core_result(owner.gate(2, epoch))?;
    let mut id = 0;
    let mut poll = epoch;
    let mut levels = 0;
    let mut skipped = 0;
    let quantum = (hw.frequency / 1000).max(1);
    loop {
        if skipped == cpus.len() {
            // Every runner has yielded. No monitor can signal in parallel
            // in this serialized profile. Leave the physical CPU idle until
            // the next timer or provider poll, outside any guest charge.
            let now = ticks();
            if poll > now {
                arm_timer(poll)?;
                super::super::wait_until_timer(poll)?;
            }
            skipped = 0;
        }
        if !cpus[id].online {
            if !cpus.iter().any(|c| c.online) {
                return Err("VM1 no online CPU");
            }
            skipped += 1;
            id = (id + 1) % cpus.len();
            continue;
        }
        let now = ticks();
        if now >= poll {
            let mut w = [0; 16];
            w[0] = 3;
            w[13] = owner.vm.virtual_count(now);
            call(owner, monitor, &mut w)?;
            if w[2] != levels {
                if cfg.arg1 != 0 && w[2] & !8 != 0 {
                    return Err("KHI unexpected device line");
                }
                let changed = levels ^ w[2];
                levels = w[2];
                if links {
                    report.lines += core_result(owner.set_levels(levels))?;
                } else {
                    gic::lines(&mut owner.vm, levels)?;
                    report.lines += u64::from(changed.count_ones());
                }
            }
            poll = now.wrapping_add(quantum);
        }
        let cpu = &mut cpus[id];
        let run = core_result(owner.runner(id as u64, cpu.generation))?;
        let f = &mut cpu.frame;
        let (v, p) = f.due(now, epoch);
        core_result(owner.vm.timers(run.id, run.generation, v, p))?;
        if cpu.wait_exit != 0 {
            let exit = cpu.wait_exit;
            if !core_result(owner.poll_wfi(run, exit))? {
                skipped += 1;
                id = (id + 1) % cpus.len();
                continue;
            }
            core_result(owner.complete(run, exit, 0, 0))?;
            report.wake += 1;
            cpu.wait_exit = 0;
        }
        if let Some(deadline) = cpu.idle_until {
            if owner.vm.virtual_count(now) < deadline && levels & 8 == 0 {
                skipped += 1;
                id = (id + 1) % cpus.len();
                continue;
            }
            cpu.idle_until = None;
        }
        skipped = 0;
        monitor.suspend(run)?;
        let start = ticks();
        let budget = core_result(owner.begin(run, start))?;
        arm_timer(start.wrapping_add(budget))?;
        if core_result(owner.vm.recheck(run))?.is_some() {
            return Err("VM1 unexpected kick");
        }
        f.x = *core_result(owner.vm.guest_regs(run))?;
        f.pc = core_result(owner.vm.guest_pc(run))?;
        gic::load(&owner.vm, run.id, f, hw.lists);
        let old = f.lr;
        // A notification does not end the 0905 decision. The physical
        // deadline remains armed, including across a sequence of stores.
        let ready = monitor.ready_bells();
        let mut signalled = false;
        loop {
            hw.enter(f, run.id, epoch)?;
            report.entries += 1;
            if !bells
                || ready == 0
                || !core_result(owner.post_bell(run, f.pc, trap(cfg, f), ready))?
            {
                break;
            }
            signalled = true;
            report.bells += 1;
            f.pc = core_result(owner.vm.guest_pc(run))?;
        }
        let spent = core_result(owner.settle(run, ticks()))?;
        if f.vector == 1 {
            report.budget_exits += 1;
            if cfg.arg1 != 0 {
                report.sample.observe(f, cfg);
            }
            acknowledge_timer()?
        } else {
            // SAFETY: The transition restored E2H and TGE. Disable only
            // the current host's private timer before invoking providers.
            unsafe { asm!("msr cntp_ctl_el0,xzr", "isb", options(nostack)) }
        }
        gic::reclaim(&mut owner.vm, run.id, f, old)?;
        *core_result(owner.vm.guest_regs(run))? = f.x;
        let reason = trap(cfg, f);
        let pc = if reason == Trap::Hvc {
            f.pc.wrapping_sub(4)
        } else {
            f.pc
        };
        let entry = core_result(owner.vm.leave(run, pc, f.esr, reason, spent))?.words;
        monitor.resume(run, entry[0])?;
        if signalled {
            let mut w = [0; 16];
            w[0] = 11;
            w[2] = oid;
            w[3] = core_result(owner.take_bells())?;
            if w[3] == 0 {
                return Err("VM1 lost bell");
            }
            call(owner, monitor, &mut w)?;
            report.bell_wakes += 1;
        }
        let mut power = Power::Continue;
        let (action, value) = match entry[3] {
            1 if cfg.lazy() && entry[6] & !4095 == demand::GPA => {
                // SAFETY: the faulting VCPU has left hardware, and its
                // exact stage-2 root is still pinned until completion.
                unsafe {
                    let fill = cfg.request(&mut owner.vm)?;
                    cfg.publish(&mut owner.vm, fill)?;
                }
                (0, 0)
            }
            2 => (1, mmio(owner, monitor, run.id, entry[6], entry[8], None)?),
            3 => {
                mmio(owner, monitor, run.id, entry[6], entry[8], Some(entry[9]))?;
                (2, 0)
            }
            4 => {
                let cpu_on = matches!(cpus[id].frame.x[0] as u32, 0x84000003 | 0xc4000003);
                let (p, v) = psci(owner, cpus, cfg, id, monitor)?;
                report.on += u64::from(cpu_on && v == 0);
                power = p;
                (
                    if matches!(power, Power::Off | Power::Shutdown | Power::Reset) {
                        3
                    } else {
                        2
                    },
                    v,
                )
            }
            5 if entry[11] == 0 => {
                report.wfi += 1;
                if core_result(owner.park_wfi(run, entry[0]))? {
                    report.wait_0703 += 1;
                    cpus[id].wait_exit = entry[0];
                    id = (id + 1) % cpus.len();
                    continue;
                }
                power = Power::Yield;
                (0, 0)
            }
            5..=8 => {
                power = Power::Yield;
                (0, 0)
            }
            9 if f.esr >> 26 == 0x18 && (f.esr & 0x003f_fc1f) == 0x003a_3016 => {
                let reg = (f.esr >> 5 & 31) as usize;
                report.sgi += 1;
                gic::sgi(&mut owner.vm, run.id, f.x.get(reg).copied().unwrap_or(0))?;
                core_result(owner.vm.registers(
                    run,
                    true,
                    &mut [[
                        glenda_core::hypervisor::reg_id(2, 0),
                        pc.checked_add(4).ok_or("VM1 invalid continuation")?,
                        0,
                    ]],
                    ticks(),
                ))?;
                (0, 0)
            }
            9 if f.esr >> 26 == 0x18 => {
                let result = hw
                    .id_register(f.esr)
                    .ok_or("VM1 unsupported system register")?;
                let reg = (f.esr >> 5 & 31) as u32;
                let mut updates = [
                    [
                        glenda_core::hypervisor::reg_id(2, 0),
                        pc.checked_add(4).ok_or("VM1 invalid continuation")?,
                        0,
                    ],
                    [glenda_core::hypervisor::reg_id(1, reg), result, 0],
                ];
                core_result(owner.vm.registers(
                    run,
                    true,
                    &mut updates[..if reg < 31 { 2 } else { 1 }],
                    ticks(),
                ))?;
                (0, 0)
            }
            9 if f.esr >> 26 == 0x24 && (12..=15).contains(&(f.esr & 63)) => {
                return Err("VM1 stage 2 permission fault");
            }
            _ => return Err("VM1 unknown hardware exit"),
        };
        core_result(owner.complete(run, entry[0], action, value))?;
        match power {
            Power::Continue => continue,
            Power::Off => {
                report.off += 1;
                cpus[id].online = false;
            }
            Power::Yield => {}
            Power::Reset | Power::Shutdown => {
                core_result(owner.gate(3, 0))?;
                monitor.quiesce(oid)?;
                if links {
                    report.lines += owner.set_levels(0).map_err(|_| "VM1 lower device lines")?;
                    (report.retired_links, report.stale_links) =
                        owner.retire_links().map_err(|_| "VM1 unlink provider")?;
                } else if cfg.arg1 != 0 && levels != 0 {
                    gic::lines(&mut owner.vm, 0)?;
                    report.lines += 1;
                }
                // SAFETY: read the final receipt before table retirement.
                (report.demand_creates, report.demand_joins) = unsafe { cfg.demand_counts() };
                hardware::invalidate();
                report.wait_retired = owner.blocked_runners();
                core_result(owner.gate(4, 0))?;
                if owner.blocked_runners() != 0
                    || report.wait_0703 != report.wake + report.wait_retired
                {
                    return Err("VM1 unaccounted WFI continuation");
                }
                report.charged = owner.charged_ticks();
                monitor.retired(&report);
                return if power == Power::Reset {
                    Ok(Stop::Reset)
                } else {
                    Ok(Stop::Shutdown)
                };
            }
        }
        id = (id + 1) % cpus.len();
    }
}
