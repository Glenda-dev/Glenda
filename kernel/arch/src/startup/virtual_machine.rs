//! VM1 platform grants. The Go monitor owns payload validation, the virtual
//! device state and GPA accesses. This bridge only moves bounded byte loans.
use super::*;
mod external;
mod guest_ram;
mod idle;
mod hosted;
mod hosted_runner;
mod manager;
mod channels;
use crate::machine::hypervisor::{self, Config};
use glenda_core::carrier::{Hosted, HostedConfig};
use spin::Once;

const VM_BYTES: u64 = 512 << 20;
const VOLUME_BYTES: u64 = 16 << 20;
const HOSTED: u64 = 0xffff_fffe_c000_0000;
const MAX_TRANSFER: u64 = 65536;
const BAD: u64 = (-22i64) as u64;
struct Devices {
    monitor: Service,
    volume: u64,
    serial_peer: bool,
    exports:bool,
}
static DEVICES: Once<Devices> = Once::new();
// The launch profile is synchronous and confined to the boot CPU. Gate
// authorization must outlive the last hardware exit, including cleanup,
// but must not survive terminal retirement of the management instance.
static LIVE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

struct DeviceLease;
impl Drop for DeviceLease {
    fn drop(&mut self) {
        // Any early return closes the grant. The supervisor retains the
        // failed boot lease instead of reassigning uncertain resources.
        LIVE.store(0, Ordering::Release);
    }
}
fn authorize(op: u64) -> bool {
    let mask = LIVE.load(Ordering::Acquire);
    match op {
        1 | 2 => mask & 1 != 0,
        3..=5 => mask & 2 != 0,
        6 | 7 => mask & 4 != 0,
        8..=10 => mask == 7,
        11|12=>mask==7 && DEVICES.get().is_some_and(|io|io.exports),
        _ => false,
    }
}


fn send(bytes: &[u8]) {
    for &b in bytes {
        machine::put(b);
    }
}

fn input() -> Option<u8> {
    crate::resident::uart_get().ok().map(|v| v as u8)
}

// A separate host test process provides a raw-sector store and an
// independent Ethernet peer. There is no disk or socket on the host
// unless the signed root explicitly selects this transport.
fn exchange(op: u64, offset: u64, buf: &mut [u8]) -> u64 {
    send(b"\x1b]GV1");
    send(&[op as u8]);
    send(&offset.to_le_bytes());
    send(&(buf.len() as u32).to_le_bytes());
    if matches!(op, 4 | 7) {
        send(buf);
    }
    let begin = machine::ticks();
    let receive = |dest: &mut [u8]| -> bool {
        for b in dest {
            loop {
                if let Some(c) = input() {
                    *b = c;
                    break;
                }
                if machine::ticks().wrapping_sub(begin) > 625_000_000 {
                    return false;
                }
                core::hint::spin_loop();
            }
        }
        true
    };
    let mut len = [0; 4];
    if !receive(&mut len) {
        return BAD;
    }
    let n = u32::from_le_bytes(len) as usize;
    if n > buf.len() || (matches!(op, 3 | 6) && !receive(&mut buf[..n])) {
        return BAD;
    }
    n as u64
}

extern "C" fn gate(h: u64, op: u64, addr: u64, n: u64, offset: u64, reserved: u64) -> u64 {
    if !authorize(op) {return BAD;}
    let Some(io) = DEVICES.get() else { return BAD };
    if h != 0 || reserved != 0 || n > MAX_TRANSFER || !io.monitor.owns(addr, n) {
        return BAD;
    }
    // SAFETY: The approved monitor synchronously lends one in-bounds,
    // private staging area. GPA arguments are offsets, never host pointers.
    let data = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, n as usize) };
    match op {
        1 => {
            let mut count = 0;
            for b in data {
                let Some(v) = input() else { break };
                *b = v;
                count += 1;
            }
            count
        }
        2 => {
            send(data);
            manager::capture(data);
            n
        }
        11|12=>channels::transfer(op,offset,data),
        3..=7 if io.serial_peer => exchange(op, offset, data),
        3 | 4 if offset.checked_add(n).is_some_and(|end| end <= VOLUME_BYTES) => {
            // SAFETY: This range belongs only to the VM's private,
            // volatile block grant and cannot overlap the service arena.
            let disk = unsafe {
                core::slice::from_raw_parts_mut((io.volume + offset) as *mut u8, n as usize)
            };
            if op == 3 {
                data.copy_from_slice(disk);
            } else {
                disk.copy_from_slice(data);
            }
            n
        }
        10 if offset == 0 && guest_ram::loan(data).is_ok() => n,
        8 | 9 => {
            match guest_ram::transfer(offset, op == 9, data) {
                Ok(()) => n,
                Err(glenda_core::cspace::STALE) => glenda_core::cspace::STALE as u64,
                Err(_) => BAD,
            }
        }
        5 | 6 => 0,
        7 => n,
        _ => BAD,
    }
}

pub(super) fn run(
    boot: &BootInfo<'_>,
    kind: Personality,
    root: Root<'_>,
    service: Service,
    execution: crate::leaf::rescue::Service,
    ram: &mut Ram,
    tables: &mut Tables,
) -> Result<()> {
    let hosted = kind == Personality::XnuHosted;
    let khi = kind != Personality::Vm1;
    let links = match root.get(b"etc/glenda/chimera.links") {
        Ok(b"vm1-v1") if !khi => true,
        Ok(b"khi-v1") if khi && !hosted => true,
        Ok(_) => return Err("invalid VM notification profile"),
        Err(_) => false,
    };
    let move_user = match root.get(b"etc/glenda/chimera.move") {
        Ok(b"external-v1\n") if hosted => true,
        Ok(_) => return Err("invalid external workload"),
        Err(_) => false,
    };
    if kind.needs_vhe() != machine::at_el2() {
        return Err("wrong host execution level");
    }
    let (image, aux) = if !khi {
        (root.get(b"Image")?, root.get(b"initramfs.cpio")?)
    } else if hosted {
        (root.get(b"hosted.khp")?, &[][..])
    } else {
        (root.get(b"xnu.khp")?, &[][..])
    };

    let cpus = if khi { 1 } else { 2 };
    let backend = if hosted { 3 } else if khi { 2 } else { 1 };
    let mut management = manager::Manager::load(boot, root, ram, tables, backend, image, aux, cpus, execution)?;
    let deferred = match root.get(b"etc/glenda/chimera.block") {
        Ok(b"defer-read-v1\n") if khi => true,
        Ok(_) => return Err("invalid block delivery policy"),
        Err(_) => false,
    };
    let unordered = khi && root.get(b"etc/glenda/chimera.channels") == Ok(b"clients-v2\n");
    let client = match root.get(b"etc/glenda/chimera.client") {
        Ok(b"tool-v2\n") => Some((root.get(b"guest.elf")?,ram.take(if unordered {6*BIG}else{3*BIG},BIG)?)),
        Ok(_) => return Err("invalid management tool policy"),
        Err(_) => None,
    };
    let exports=match root.get(b"etc/glenda/chimera.channels"){
        Ok(b"probe-v1\n") if khi=>true,
        Ok(b"clients-v2\n") if unordered && client.is_some()=>{channels::enable_disorder();true},
        Ok(b"clients-v1\n") if khi && client.is_some()=>{channels::enable();true},
        Ok(_)=>return Err("invalid channel policy"),
        Err(_)=>false,
    };
    let ram_pa = ram.take(VM_BYTES, BIG)?;
    let direct = machine::DIRECT + ram_pa;
    let tables_pa = ram.take(hypervisor::RESERVE_BYTES, PAGE)?;
    let volume = machine::DIRECT + ram.take(VOLUME_BYTES, PAGE)?;
    let serial_peer = root.get(b"io.transport") == Ok(b"serial-v1\n");
    DEVICES.call_once(|| Devices {
        monitor: service,
        volume,
        serial_peer,
        exports,
    });
    let mut binding = if hosted {
        Some(Binding::prepare(boot, image, ram, ram_pa)?)
    } else {
        None
    };
    let mut resets = 0;
    let mut device_lease = None;
    loop {
        let mut start = [0u64; 16];
        start[..12].copy_from_slice(&[
            if khi { 7 } else { 0 },
            direct,
            VM_BYTES,
            image.as_ptr() as u64,
            image.len() as u64,
            if khi { 0 } else { aux.as_ptr() as u64 },
            if khi {
                if hosted { 2 } else { 1 }
            } else {
                aux.len() as u64
            },
            cpus,
            boot.clock_hz(),
            gate as *const () as u64,
            VOLUME_BYTES,
            0,
        ]);
        if let Some(b) = &binding {
            start[12] = b.roles.as_ptr() as u64;
            start[13] = b.roles.len() as u64;
        }
        start[14] = u64::from(deferred) | (u64::from(exports) << 1);
        if !hosted {
            start[15] = 1;
        }
        service.call(&mut start)?;
        if start[0] != 0 {
            return Err("Chimera rejected boot configuration");
        }
        if exports{
            let mut plan=[0;16];plan[0]=12;plan[2]=7;plan[3..6].copy_from_slice(&channels::GENERATIONS);
            service.call(&mut plan)?;
            if plan[0]!=0{return Err("channel installation")}
        }
        let entry = start[1];
        let rx_bytes = if khi { start[4] } else { 0 };
        let arg0 = start[2];
        let arg1 = if khi { start[3] } else { 0 };
        if khi {
            inspect_khb(direct, &start, hosted, exports)?;
        }
        let cfg = Config {
            ram_pa,
            ram_bytes: VM_BYTES,
            ram_gpa: 0x4000_0000,
            entry,
            arg0,
            arg1,
            rx_bytes,
            tables_pa,
            cpu_count: cpus,
        };
        log(format_args!(
            "GLENDA:CHIMERA mode={kind:?} cpus={cpus} ram=512MiB pc={entry:#x} x0={arg0:#x} x1={arg1}"
        ));
        if resets == 0 {
            if let Some((elf,pa))=client { management.tool(boot,elf,pa,tables,0)?; }
            else { management.start()?; }
            LIVE.compare_exchange(0, 7, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| "old Chimera grant")?;
            device_lease = Some(DeviceLease);
        }
        let mut count = 0u64;
        if let Some(b) = &mut binding {
            let mut frames = [[0;4];1];
            // SAFETY: The supervisor owns this fresh page exclusively. No
            // KHP1 code, role window or guest RAM view can reference it.
            let heap = machine::DIRECT + ram.take(PAGE, PAGE)?;
            let span = unsafe { &mut *(heap as *mut [[u64; 4]; 3]) };
            let mut monitor = hosted_runner::Runner::new(service,b.owner,&mut frames,span,&mut count)?;
            run_hosted(boot, &cfg, tables, b, &start, move_user, client, &mut management, &mut monitor)?;
        } else {
            if !khi {
                use sha2::{Digest, Sha256};
                let len = start[3];
                let off = arg0
                    .checked_sub(cfg.ram_gpa)
                    .filter(|&v| {
                        len > 0 && len <= BIG && v.checked_add(len).is_some_and(|n| n <= VM_BYTES)
                    })
                    .ok_or("VM1 DTB range")?;
                // SAFETY: The monitor returned its staging loan. This
                // bounded, immutable DTB is still mapped until seal().
                let dtb = unsafe {
                    core::slice::from_raw_parts((direct + off) as *const u8, len as usize)
                };
                let hash = Sha256::digest(dtb);
                log(format_args!(
                    "GLENDA:VM1 profile features={} boot_cpus={} vcpus={} hz={} dtb_bytes={} dtb={hash:x}",
                    boot.features(),
                    boot.cpu_count(),
                    cpus,
                    boot.clock_hz(),
                    len
                ));
            }
            guest_ram::seal(tables, cfg)?;
            // SAFETY: this new service-only span is excluded from guest
            // RAM, translation tables, resident code and the device gate.
            // It stays pinned through the final callback and retirement.
            let heap=machine::DIRECT+ram.take(PAGE,PAGE)?;
            let span=unsafe{&mut *(heap as *mut [[u64;4];3])};
            let mut frames = [[0;4];1];
            let mut monitor = guest_ram::Provider {
                boot,client,
                tables,
                cfg,
                carrier: glenda_go_runtime::handoff::Carrier::new(
                    service, &mut frames, resets+1, service.entry,
                ).map_err(|_|"VM1 Go registration")?,
                continuation:guest_ram::Continuation::new(span,resets+1).map_err(|_|"monitor continuation heap")?,
                last:None,
                pending: None,
                stopped: false,
                resumes: 0,
                count: &mut count,
                management: &mut management,
                khi,
                idle: if khi {Some(idle::Lane::install()?)} else {None},
                pause: serial_peer && !khi,
                links, ready_bells:0,
            };
            // SAFETY: The signed monitor has installed the image and its
            // arguments. All RAM and table pages are disjoint boot grants. No
            // interrupts or other CPU can race this VHE handoff.
            let stop = unsafe { crate::platform::run_vm(boot, cfg, &mut monitor)? };
            monitor.drain()?;
            if stop == hypervisor::Stop::Reset {
                if khi || resets == 4 {
                    return Err("VM1 system reset limit");
                }
                resets += 1;
                // The monitor is synchronous. Its old device bindings cannot
                // issue further requests, and the HAL has retired the old root
                // and flushed the VMID. Only the volume survives the reboot.
                tables.map(tables.root, direct, ram_pa, VM_BYTES, 3, 0)?;
                machine::activate(tables.root, tables.low);
                // SAFETY: This is the original, exclusive boot RAM extent,
                // back in staging state with all guest access withdrawn.
                unsafe {
                    core::ptr::write_bytes(direct as *mut u8, 0, VM_BYTES as usize);
                }
                log(format_args!("GLENDA:VM1 system reset {resets}"));
                continue;
            }
        }
        if let Some((elf,pa))=client { management.tool(boot,elf,pa,tables,1)?; management.tool(boot,elf,pa,tables,2)?; }
        if exports {channels::finish()?;}
        if LIVE.swap(0, Ordering::AcqRel) != 7 || (1..=12).any(authorize) {
            return Err("Chimera device retirement");
        }
        drop(device_lease.take().ok_or("missing Chimera lease")?);
        management.retire(tables)?;
        log(format_args!("GLENDA:CHIMERA retired monitor_calls={count}"));
        return Ok(());
    }
}

/// These private role grants are minted in the registered carrier's own
/// CSpace. No local handle is imported from the payload or its globals.
struct Binding {
    carrier: Hosted,
    owner: glenda_go_runtime::handoff::Machine,
    cfg: HostedConfig,
    roles: [[u64; 4]; 6],
    stack_pa: u64,
    windows_pa: u64,
    user_pa: u64,
    route: Option<glenda_core::carrier::external::Route>,
    window_bytes: u64,
}
impl Binding {
    fn prepare(boot: &BootInfo<'_>, image: &[u8], ram: &mut Ram, image_pa: u64) -> Result<Self> {
        unsafe extern "C" {
            fn glenda_hosted_invoke();
        }
        // Read only the geometry necessary to reserve private storage.
        // Chimera independently checks the complete KHP1 before publication.
        if image.len() < 4096 || &image[..4] != b"KHP1" {
            return Err("hosted KHP1 header");
        }
        let field = |n: usize| u64::from_le_bytes(image[n..n + 8].try_into().unwrap());
        let (rx, ro, rw) = (field(104), field(136), field(168));
        let (entry, stack_bytes, tls, stride) = (field(24), field(32), field(40), field(48));
        let win = boot.window_bytes();
        if [rx, ro, rw]
            .iter()
            .any(|&n| n == 0 || n > VM_BYTES || n % PAGE != 0)
            || rx + ro + rw > VM_BYTES
            || entry >= rx
            || entry % 4 != 0
            || stack_bytes != 65536
            || tls % 16 != 0
            || stride != PAGE
            || tls > rw - stride
            || win == 0
            || win > BIG / 2
            || !win.is_multiple_of(PAGE)
        {
            return Err("hosted KHP1 geometry");
        }
        let stack_pa = ram.take(BIG, BIG)?;
        let windows_pa = ram.take(BIG, BIG)?;
        let stack = STACK_VA + 32 * (STACK_BYTES + PAGE);
        let tx = stack + stack_bytes + PAGE;
        let cfg = HostedConfig {
            code: [HOSTED, rx],
            ro: [HOSTED + rx, ro],
            data: [HOSTED + rx + ro, rw],
            stack: [stack, stack_bytes],
            tx,
            rx: tx + win,
            tls: HOSTED + rx + ro + tls,
            entry: HOSTED + entry,
            invoke_va: glenda_hosted_invoke as *const () as u64,
        };
        // SAFETY: Not published yet, fresh supervisor-only RAM. This
        // staging alias is withdrawn before the carrier can run.
        let scratch = unsafe {
            core::slice::from_raw_parts_mut(
                (machine::DIRECT + windows_pa + win) as *mut u8,
                win as usize,
            )
        };
        let mut carrier = Hosted::register(
            &mut INITIAL.lock(),
            boot,
            &cfg,
            [image_pa, stack_pa, windows_pa],
            scratch,
        )
        .map_err(|_| "hosted registration")?;
        let route = glenda_core::carrier::external::Route::install(&mut carrier, 0x41)
            .map_err(|_| "KHS1 fault route")?;
        let space = carrier.space_mut();
        // The principal is from the freshly registered read-only GST1
        // header. Bind the runtime task to the installed thread branch.
        let thread = space.lookup(0x11).map_err(|_| "KHP1 thread")?;
        let owner = glenda_go_runtime::handoff::Machine {
            thread: thread.oid,
            principal: u64::from_le_bytes(scratch[312..320].try_into().unwrap()),
            execution: thread.branch,
        };
        let mut roles = [[0u64; 4]; 6];
        for (i, (kind, ty, need)) in [
            (1, 6, 0x8800),
            (2, 7, 0x3000),
            (3, 6, 0x400),
            (4, 6, 0x400),
            (6, 6, 0x400),
        ]
        .into_iter()
        .enumerate()
        {
            let local = 0x41 + i as u64;
            if i != 0 {
                space
                    .install(local, 0x4b00_0000 + kind, ty, need, true)
                    .map_err(|_| "KHS1 install")?;
            }
            let view = space.lookup(local).map_err(|_| "KHS1 local role")?;
            if view.ty != ty || view.rights != need {
                return Err("KHS1 local rights");
            }
            roles[i] = [kind, local, view.rights, view.branch];
        }
        let view = space.lookup(0x12).map_err(|_| "KHS1 local space")?;
        if view.ty != 4 || view.rights & 1 == 0 {
            return Err("KHS1 space query");
        }
        roles[5] = [7, 0, 1, view.branch];
        Ok(Self {
            carrier,
            owner,
            cfg,
            roles,
            stack_pa,
            windows_pa,
            user_pa: ram.take(BIG, BIG)?,
            route: Some(route),
            window_bytes: win,
        })
    }

    // Leave has been acknowledged on the supervisor stack. The service
    // cannot run during withdrawal. Keep all branch leases until the last
    // instruction and data alias has been retired from the active root.
    fn withdraw(&self, cfg: &Config, tables: &mut Tables) -> Result<()> {
        let c = &self.cfg;
        let direct = machine::DIRECT + cfg.ram_pa;
        for (va, flags) in [(HOSTED, 5), (direct, 1)] {
            let mut off = 0;
            for (len, f) in [(c.code[1], flags), (c.ro[1], 1), (c.data[1], 3)] {
                tables.withdraw_exact(va + off, cfg.ram_pa + off, len, f)?;
                off += len;
            }
        }
        tables.withdraw_exact(c.stack[0], self.stack_pa, c.stack[1], 3)?;
        tables.withdraw_exact(c.tx, self.windows_pa, self.window_bytes, 3)?;
        tables.withdraw_exact(
            c.rx,
            self.windows_pa + self.window_bytes,
            self.window_bytes,
            1,
        )?;
        Ok(())
    }

    fn publish(&self, cfg: &Config, tables: &mut Tables, layout: &[u64; 16]) -> Result<()> {
        let c = &self.cfg;
        let [_, rx] = c.code;
        let [_, ro] = c.ro;
        let [_, rw] = c.data;
        if layout[4..8] != [rx, ro, rw, c.stack[1]]
            || cfg.entry != cfg.ram_gpa + layout[8]
            || layout[8] != c.entry - HOSTED
            || cfg.arg1 != 416
            || layout[10] != c.tls - c.data[0]
        {
            return Err("KHP1 layout disagreement");
        }
        let direct = machine::DIRECT + cfg.ram_pa;
        machine::publish_code(direct, rx);
        let extent = (rx + ro + rw).next_multiple_of(BIG);
        for off in (0..extent).step_by(BIG as usize) {
            tables.withdraw_ram(cfg.ram_pa + off)?;
        }
        // The provider reads through an NX view. Both RX and the immutable
        // KHS1/KHB1 records lose every writable staging alias.
        for (va, flags) in [(HOSTED, 5), (direct, 1)] {
            for (off, len, f) in [(0, rx, flags), (rx, ro, 1), (rx + ro, rw, 3)] {
                tables.map(tables.root, va + off, cfg.ram_pa + off, len, f, 0)?;
            }
        }
        if rx + ro + rw < extent {
            let off = rx + ro + rw;
            tables.map(
                tables.root,
                direct + off,
                cfg.ram_pa + off,
                extent - off,
                3,
                0,
            )?;
        }
        tables.withdraw_ram(self.stack_pa)?;
        tables.withdraw_ram(self.windows_pa)?;
        tables.map(tables.root, c.stack[0], self.stack_pa, c.stack[1], 3, 0)?;
        tables.map(tables.root, c.tx, self.windows_pa, self.window_bytes, 3, 0)?;
        tables.map(
            tables.root,
            c.rx,
            self.windows_pa + self.window_bytes,
            self.window_bytes,
            1,
            0,
        )?;
        machine::activate(tables.root, tables.low);
        log(format_args!(
            "GLENDA:KHS1 roles={} rx={rx} ro={ro} rw={rw} stack={} TLS={:#x}",
            self.roles.len(),
            c.stack[1],
            c.tls
        ));
        Ok(())
    }
}

fn run_hosted(
    boot: &BootInfo<'_>,
    cfg: &Config,
    tables: &mut Tables,
    b: &mut Binding,
    layout: &[u64; 16],
    move_user: bool,
    client:Option<(&[u8],u64)>,
    management: &mut manager::Manager,
    monitor: &mut hosted_runner::Runner<'_>,
) -> Result<()> {
    b.publish(cfg, tables, layout)?;
    let direct = machine::DIRECT + cfg.ram_pa;
    let mut frame = [0u64; 16];
    let origin = machine::ticks();
    let mut account = hosted::Account::default();
    let mut lane = idle::Lane::install()?;
    frame[12] = 0x535643;
    let mut external_started = false;
    loop {
        frame[13] = machine::ticks().saturating_sub(origin);
        frame[14] = b.cfg.stack[0];
        frame[15] = b.cfg.stack[0] + b.cfg.stack[1];
        let status = monitor.activate(&mut account, |a| {
            a.call(boot, b, &mut frame, direct, cfg.arg1)
        })?;
        if status == 0x101 && !external_started {
            external_started = true;
            external::exercise(boot, b, cfg, tables, &mut account, monitor, &mut frame, move_user, management)?;
            continue;
        }
        if status != 0 || frame[0] != 6 {
            log(format_args!(
                "KHI hosted return {} op {}",
                status as i64, frame[0]
            ));
            return Err("KHI hosted return");
        }
        frame[13] = machine::ticks().saturating_sub(origin);
        monitor.call(&mut frame)?;
        if frame[10] == 2 {
            lane.park(&mut frame,boot.clock_hz(),|step| {
                if b.carrier.access().is_ok() { return Err("active hosted idle"); }
                if let idle::Step::Poll(w) = step {
                    w[13]=machine::ticks().saturating_sub(origin);
                    monitor.call(w)?;
                }
                Ok(())
            })?;
        }
        if frame[9]==1 {management.observe()?;}
        if channels::ready(){management.step_exports(boot,client,tables)?;}
        if frame[0] != 0 {
            return Err("KHI hosted request");
        }
        if frame[10] == 3 {
            observe_block(&frame);
            if account.checked != account.permits {
                return Err("hosted return accounting");
            }
            log(format_args!("GLENDA:KHI resident returns={} tls=1 stack=1", account.checked));
            if account.guard_armed {
                log(format_args!("GLENDA:KHI guard bytes=256 irq={} warmup={}",
                    account.guard_irqs,account.guard_warmup));
            }
            if account.neon != 0 {
                log(format_args!("GLENDA:KHI NEON sampled={}", account.neon));
            }
            if account.samples != 0 {
                log(format_args!(
                    "GLENDA:KHI sample count={} pc_offset={} stack_depth={} invalid={}",
                    account.samples, account.relative_pc, account.stack_depth, account.invalid_samples
                ));
            }
            log(format_args!(
                "GLENDA:KHI host permits={} irq={} inside={} charged_ticks={}",
                account.permits, account.interrupts, account.inside, account.ticks
            ));
            b.withdraw(cfg, tables)?;
            b.carrier
                .retire(&mut INITIAL.lock())
                .map_err(|_| "hosted retirement")?;
            monitor.retire(b)?;
            log(format_args!(
                "GLENDA:KHI Leave kind={} status={}",
                frame[11], frame[12] as i64
            ));
            return if frame[11] == 2 && frame[12] == 0 {
                Ok(())
            } else {
                Err("KHI payload failure")
            };
        }
    }
}


fn observe_block(frame: &[u64; 16]) {
    let counts = frame[8];
    log(format_args!(
        "GLENDA:KHI control accepted={} absolute={} avail={} used={}",
        frame[14], frame[7], frame[15] as u16, frame[15] >> 16
    ));
    if counts != 0 {
        log(format_args!(
            "GLENDA:KHI deferred published={} stale={}",
            counts >> 32, counts as u32
        ));
    }
}

// The boot loan still has a unique owner. Inspect exact validated lengths
// before sealing, with no direct RAM read in the running monitor.
fn inspect_khb(direct: u64, start: &[u64; 16], hosted: bool, exports: bool) -> Result<()> {
    use sha2::{Digest, Sha256};
    let [_, _, base, size, rx, ro, _, _, _, bind, ..] = *start;
    if base != 0x5fc0_0000 || size != 416 {
        return Err("KHI boot extent");
    }
    let view = |offset: u64| -> Result<&[u8]> {
        if offset > VM_BYTES - size {
            return Err("KHI boot range");
        }
        let va = direct.checked_add(offset).ok_or("KHI boot address")?;
        // SAFETY: Direct denotes the pinned boot allocation of VM_BYTES.
        // No runner is live and both ends lie inside that allocation.
        Ok(unsafe { core::slice::from_raw_parts(va as *const u8, size as usize) })
    };
    let block = view(base - 0x4000_0000)?;
    let offered = u64::from_le_bytes(block[16..24].try_into().unwrap());
    if offered != if exports { 223 } else { 31 } {
        return Err("KHI offered features");
    }
    if hosted {
        let local = bind.checked_add(1024).ok_or("KHI bind address")?;
        if local.checked_add(size).is_none_or(|end| end > ro)
            || view(rx.checked_add(local).ok_or("KHI bind overflow")?)? != block
        {
            return Err("KHI binding copy");
        }
    }
    let hash = Sha256::digest(block);
    log(format_args!("GLENDA:KHI KHB1 bytes={size} offered={offered} copy={} sha256={hash:x}", hosted as u8));
    Ok(())
}
