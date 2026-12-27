//! Single-CPU resident module host. All components are signed, privileged,
//! mutually trusted native code. No user-mode pointer is dereferenced by
//! the gateway. Calls lend the data window synchronously down an acyclic
//! chain and return to a separate stack and control page for each subject.
use crate::{
    leaf, machine,
    pages::{
        Pages,
        layout::{ALLOCATOR, LARGE_META, LARGE_VOLUMES, Layout, SMALL},
    },
    paging::{PAGE, Tables},
    platform::{INITIAL, UART, debug, detail, fail, log, options, show_details, status},
    tasks::{self, Frame, Trap},
    vm::Vm,
};
use core::{
    ptr,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};
use glenda_core::boot::{BootInfo, FREE, MMIO, Memory};
use glenda_module::{
    Approval, MAX_IMAGE,
    resident::{ROLES, Routes},
};
use spin::{Mutex, Once};

const M: u64 = 1 << 20;
const EXTRA: u64 = 0xffff_ffff_c800_0000;
const CODE: u64 = 0xffff_ffff_d000_0000;
const QUEUE: u64 = 0xffff_ffff_e100_1000;
const DEVICE: u64 = QUEUE + 2 * PAGE;
const LOAN: u64 = 0xffff_ffff_e200_0000;
const LIMIT: u64 = 4 * M;
const DIRTY: u64 = LOAN + LIMIT;
const BANK: u64 = 0xffff_ffff_e400_0000;
const STRIDE: u64 = M / 2;
const BLK: u64 = 6;
const ENV: u64 = 16;
const SYSTEM: u64 = 17;
const NET: u64 = 19;
const PCI: bool = matches!(machine::MACHINE, 62 | 258);
pub(super) const BLOCK_BAR: u64 = 0xffff_ffff_e1c0_0000;
const NET_BAR: u64 = 0xffff_ffff_e1c1_0000;
const BLK_VA: u64 = QUEUE - PAGE;
const NET_VA: u64 = if machine::MACHINE == 183 {
    BLK_VA + 512
} else {
    0xffff_ffff_e180_0000
};
const N: usize = ROLES.len();
// The product's pinned grants, indexed by caller, provider and operation.
// Only the signed supervisor publishes a generation. On this CPU a change
// occurs exclusively between requests while publication is sealed.
static METHOD: [[AtomicU64; N]; N] = [const { [const { AtomicU64::new(0) }; N] }; N];
const SLOTS: usize = 65;
const fn control(h: u64) -> u64 {
    BANK + h * STRIDE
}
type Reply = Result<u64, i64>;
type Record = [u64; 512];

mod remote;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64"))]
mod parallel;

struct Host {
    embedded: bool,
    remote: Mutex<Option<remote::Remote>>,
    approved_file: Option<glenda_module::assembly::fabric::FilePermit>,
    boot_id: [u8; 16],
    layout: Layout,
    entries: [u64; ROLES.len()],
    approved: Routes,
    scale: glenda_core::clock::ClockScale,
    dma_net: u64,
    owner: AtomicU64,
    active: AtomicU64,
    slot: AtomicU64,
    vm: Mutex<Vm>,
    sync_stats: Mutex<SyncStats>,
    // Only the dispatch CPU updates these. A service may read them while
    // the dispatched thread is stopped and its loan is exclusively held.
    user_ticks: AtomicU64,
    idle_ticks: AtomicU64,
    switches: AtomicU64,
    timers: AtomicU64,
    boot_seconds: u64,
}

// One serialized storage call can issue multiple nested driver operations.
// Count only explicit checkpoints, excluding root prefetch and replay.
// Keep raw ticks until shutdown, without logging individual transfers.
#[derive(Default)]
struct SyncStats {
    active: bool,
    count: u64,
    ticks: u64,
    driver: [u64; 3],
    barriers: u64,
}

#[derive(Clone, Copy)]
struct Context {
    frame: Frame,
    root: u64,
    saved: u64,
    identity: [u64; 4],
}
const EMPTY: Context = Context {
    frame: Frame::new(0, 0),
    root: 0,
    saved: 0,
    identity: [0; 4],
};
static CONTEXTS: Mutex<[Context; SLOTS]> = Mutex::new([EMPTY; SLOTS]);
static HOST: Once<Host> = Once::new();

// Contexts are the ownership table. An exec transaction keeps its old root
// live until commit. Scan only on exit and exec, under the context lock.
fn other_owner(users: &[Context; SLOTS], slot: usize, root: u64) -> bool {
    users
        .iter()
        .enumerate()
        .any(|(i, ctx)| i != slot && (ctx.root == root || ctx.saved == root))
}

unsafe extern "C" {
    fn glenda_leaf_call(entry: u64, stack: u64, reason: u64, argument: u64) -> u64;
}

pub(crate) mod embedded;
fn stage<'a>(
    boot: &BootInfo<'_>,
    ram: Memory,
    layout: Layout,
    index: &Approval<'_>,
    modules: impl Iterator<Item = Result<(u32, &'a [u8]), &'static str>>,
    embedded: bool,
) -> Result<(Tables, [u64; N], Routes), &'static str> {
    let volume = layout.volume;
    let pa = layout.tables;
    let pool = Memory {
        pa,
        va: machine::DIRECT + pa,
        bytes: layout.loan - pa,
        ..ram
    };
    let mut tables = Tables::temporary(boot, pool)?;
    #[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
    parallel::map_stacks(boot, &mut tables)?;
    let root = tables.root;
    tables.map(root, pool.va, pa, pool.bytes, 3, 0)?;
    for r in boot.memory().filter(|r| {
        (!embedded || machine::MACHINE == 62 && r.va == 0xffff_ffff_e1c2_0000)
            && r.kind == MMIO
            && r.va != UART
            && r.va != 0
    }) {
        tables.map(root, r.va, r.pa, r.bytes, r.flags, r.attr)?;
    }
    tables.map(root, layout.volume_va, layout.start, volume, 3, 0)?;
    if volume != SMALL {
        let storage = layout.metadata - LARGE_META;
        tables.map(root, ALLOCATOR, storage, LARGE_META, 3, 0)?;
        // SAFETY: Private allocator metadata, not yet published to the service.
        unsafe {
            ptr::write_bytes(
                (machine::DIRECT + storage) as *mut u8,
                0,
                LARGE_META as usize,
            )
        };
    }
    tables.map(root, EXTRA, layout.extra, 32 * M, 3, 0)?;
    tables.map(
        root,
        LOAN,
        layout.loan,
        LIMIT + layout.bitmap() + PAGE,
        3,
        0,
    )?;
    tables.map(root, QUEUE, layout.loan + 8 * M, PAGE, 3, 0)?;
    tables.map(root, DEVICE, layout.loan + 8 * M + PAGE, PAGE, 3, 0)?;
    // SAFETY: The boot CPU exclusively owns the disjoint stack, control,
    // loan, dirty flag and queue pages in the newly admitted RAM grant.
    unsafe {
        ptr::write_bytes(
            (machine::DIRECT + layout.extra) as *mut u8,
            0,
            (32 * M) as usize,
        );
        ptr::write_bytes(
            (machine::DIRECT + layout.code + 64 * M) as *mut u8,
            0,
            (16 * M) as usize,
        );
        ptr::write_bytes(
            (machine::DIRECT + layout.loan) as *mut u8,
            0,
            (8 * M + 2 * PAGE) as usize,
        );
    }
    let mut entries = [0; ROLES.len()];
    for module in modules {
        let (id, bytes) = module?;
        let i = u64::from(id);
        if i >= 32 {
            return Err("resident module slot");
        }
        let va = CODE + i * MAX_IMAGE;
        let pa = layout.code + i * MAX_IMAGE;
        // SAFETY: Distinct approved IDs address disjoint staging areas.
        // These writable aliases are retired before any module executes.
        let dest = unsafe {
            core::slice::from_raw_parts_mut((machine::DIRECT + pa) as *mut u8, MAX_IMAGE as usize)
        };
        let image = index.load(id, bytes, boot.machine(), va, dest)?;
        let h = ROLES
            .iter()
            .position(|s| *s == image.name)
            .ok_or("unbound module")?;
        if entries[h] != 0 {
            return Err("duplicate resident role");
        }
        entries[h] = image.entry;
        for s in &image.segments {
            tables.map(root, va + s.offset, pa + s.offset, s.bytes, s.flags, 0)?;
            if s.flags == 5 {
                machine::publish_code(machine::DIRECT + pa + s.offset, s.bytes);
            }
        }
        let bank = control(h as u64);
        let pa = layout.code + 64 * M + (h as u64) * STRIDE;
        tables.map(root, bank, pa, PAGE, 3, 0)?;
        tables.map(
            root,
            bank + 2 * PAGE,
            pa + 2 * PAGE,
            STRIDE - 3 * PAGE,
            3,
            0,
        )?;
        detail(format_args!(
            "GLENDA:RESIDENT {} h={} entry={:#x}",
            image.name, h, image.entry
        ));
    }
    if entries[1..].contains(&0) {
        return Err("incomplete resident set");
    }
    // Copy the authenticated table before dropping the boot-file mapping.
    let policy = index.policy().ok_or("missing resident bindings")?;
    let approved = policy.routes;
    status(
        "Services",
        format_args!(
            "{} services bound through {} authorized routes",
            N - 1,
            approved.len()
        ),
    );
    detail(format_args!(
        "GLENDA:BINDINGS edges={} catalog={}",
        approved.len(),
        policy.catalog
    ));
    Ok((tables, entries, approved))
}

fn publish(
    tables: Tables,
    layout: Layout,
    entries: [u64; N],
    approved: Routes,
    scale: glenda_core::clock::ClockScale,
    boot_id: [u8; 16],
    embedded: bool,
    approved_file: Option<glenda_module::assembly::fabric::FilePermit>,
    executor: Option<remote::Remote>,
) -> Result<&'static Host, &'static str> {
    machine::activate(tables.root, tables.low);
    let pages = Pages::new(entries[2], control(2), control(2) + STRIDE - PAGE);
    let vm = Vm::new(tables, layout, pages)?;
    CONTEXTS.lock()[1] = Context {
        root: vm.root(),
        identity: [1, 0, 1, 1],
        ..EMPTY
    };
    #[cfg(target_arch = "loongarch64")]
    {
        // fork/clone inherit this CPU property with their initial frame.
        // Only the kernel chooses the register width on return to PLV3.
        let lasx = machine::has_lasx();
        CONTEXTS.lock()[1].frame.lasx = u64::from(lasx);
        status(
            "User SIMD",
            format_args!(
                "{}",
                if lasx {
                    "LASX (256 bit)"
                } else {
                    "LSX (128 bit)"
                }
            ),
        );
    }
    let host = HOST.call_once(|| Host {
        embedded,
        approved_file,
        remote: Mutex::new(executor),
        boot_id,
        layout,
        entries,
        approved,
        scale: scale,
        dma_net: layout.extra + 24 * M,
        owner: AtomicU64::new(0),
        active: AtomicU64::new(0),
        slot: AtomicU64::new(1),
        vm: Mutex::new(vm),
        sync_stats: Mutex::new(SyncStats::default()),
        user_ticks: AtomicU64::new(0),
        idle_ticks: AtomicU64::new(0),
        switches: AtomicU64::new(0),
        timers: AtomicU64::new(0),
        boot_seconds: crate::sources::wall_ns()
            .saturating_sub(scale.nanos(crate::platform::elapsed_ticks()))
            / 1_000_000_000,
    });
    Ok(host)
}

pub fn run(
    boot: &BootInfo<'_>,
    index: &Approval<'_>,
    (handle, base, bytes): (u64, u64, u64),
) -> Result<(), &'static str> {
    // A successful resident boot shuts down directly and never reaches
    // the native user fixture. Complete AP startup on the kernel root
    // before granting any service access to the arena or devices.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64"))]
    crate::smp::user::start();
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64")))]
    crate::smp::start();
    crate::preempt::finish();
    crate::sources::initialize(boot)?;
    let mut boot_id = [0_u8; 16];
    crate::sources::random(&mut boot_id).map_err(|_| "boot UUID entropy")?;
    boot_id[6] = boot_id[6] & 0x0f | 0x40;
    boot_id[8] = boot_id[8] & 0x3f | 0x80;
    status(
        "Clock",
        format_args!("Local timer and wall clock ready, entropy source initialized"),
    );
    status(
        "Services",
        format_args!("Starting {} authenticated modules", N - 1),
    );
    detail(format_args!(
        "GLENDA:CLOCK utc_ns={}",
        crate::sources::wall_ns()
    ));
    let block_pa = if machine::MACHINE == 183 {
        0x0a00_0000
    } else {
        0x1000_1000
    };
    let mut present = [true; 2];
    for (slot, (va, pa)) in [
        (BLK_VA, block_pa),
        (
            NET_VA & !(PAGE - 1),
            block_pa + (NET_VA & !(PAGE - 1) != BLK_VA) as u64 * PAGE,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let bar = if va == BLK_VA { BLOCK_BAR } else { NET_BAR };
        // PCI has no transport aperture for an empty slot. Record absence
        // for the management service, but never accept a malformed grant.
        if PCI && !boot.memory().any(|r| r.va == bar) {
            present[slot] = false;
            continue;
        }
        if !boot.memory().any(|r| {
            r.kind == MMIO
                && (if PCI {
                    r.va == bar && r.pa.is_multiple_of(4 * PAGE) && r.bytes == 4 * PAGE
                } else {
                    r.va == va && r.pa == pa && r.bytes == PAGE
                })
                && r.attr == 2
                && r.flags == 3
        }) {
            return Err("invalid device grant");
        }
    }
    let ram = boot
        .memory()
        .find(|r| r.kind == FREE && r.pa == base && r.bytes == bytes && r.attr == 0)
        .ok_or("resident grant")?;
    // The capacity hint only sizes the pinned windows. A short, absent
    // or unrecognized disk still traverses normal driver admission and
    // teardown. Never issue I/O before the negotiated size matches.
    let mut volume = SMALL;
    if present[0] && bytes >= LARGE_VOLUMES[0] {
        // SAFETY: The checked MMIO grant is already present in the boot
        // root. Read the two little-endian virtio-blk capacity words only
        // on the known modern block transport.
        let regs = BLK_VA as *const u32;
        unsafe {
            if PCI
                || regs.read_volatile() == 0x74726976
                    && regs.add(1).read_volatile() == 2
                    && regs.add(2).read_volatile() == 2
            {
                let capacity = if PCI {
                    (BLOCK_BAR + 0x2000) as *const u32
                } else {
                    regs.add(64)
                };
                let low = u64::from(capacity.read_volatile());
                let high = u64::from(capacity.add(1).read_volatile());
                if let Some(size) = (low | high << 32).checked_mul(512)
                    && LARGE_VOLUMES.contains(&size)
                    && Layout::new(base, bytes, size).is_ok()
                {
                    volume = size;
                }
            }
        }
    }
    let fabric = index
        .product()
        .filter(|p| p.personality == glenda_module::product::Personality::LinuxFabric);
    let usable = bytes
        .checked_sub(if fabric.is_some() { 8 * M } else { 0 })
        .ok_or("fabric grant")?;
    let layout = Layout::new(base, usable, volume)?;
    if machine::DIRECT
        .checked_add(layout.end())
        .is_none_or(|va| va > boot.image_va())
    {
        return Err("resident arena capacity");
    }
    if volume != SMALL {
        detail(format_args!(
            "GLENDA:ARENA bytes={} volume={} user={} base={:#x}",
            layout.end() - layout.start,
            volume,
            layout.user(),
            layout.start
        ));
    }
    // The lease pins this grant through final device reset and poweroff.
    let _pin = INITIAL
        .lock()
        .admit(handle, 0x210)
        .map_err(|_| "resident lease")?;
    let modules = boot
        .modules()
        .filter(|m| m.kind == 1)
        .map(|m| leaf::file(boot, m).map(|file| (m.id, file)));
    let (mut tables, entries, approved) = stage(boot, ram, layout, index, modules, false)?;
    let mut approved_file = None;
    let mut executor = None;
    if let Some(p) = fabric {
        let module = boot
            .modules()
            .find(|m| m.kind == 2 && m.id > 1)
            .ok_or("missing Linux fabric root")?;
        let controls = p.root(leaf::file(boot, module)?)?;
        approved_file = Some(glenda_module::assembly::fabric::FilePermit::read(controls)?);
        if let Ok(code) = controls.get(glenda_module::assembly::fabric::WORKER_TEXT) {
            {
                executor = Some(remote::Remote::new(
                    code,
                    approved_file.as_ref().ok_or("worker policy")?,
                )?);
            }
        }
        crate::startup::fabric::resident(boot, controls, layout.end(), base + bytes, &mut tables)?;
    }
    let host = publish(
        tables,
        layout,
        entries,
        approved,
        boot.clock_scale(),
        boot_id,
        false,
        approved_file,
        executor,
    )?;
    let roles = entries
        .iter()
        .enumerate()
        .fold(0_u64, |m, (i, &e)| m | (u64::from(e != 0) << i));
    let epoch = host.manage(1, [roles, bytes, boot.clock_hz(), handle])?;
    detail(format_args!(
        "GLENDA:PARTITION epoch={epoch} roles={roles:#x}"
    ));
    host.vm.lock().claim(epoch)?;
    let mut console = false;
    let mut block = false;
    let mut persona = false;
    let outcome = (|| {
        if host.call(7, 1, [epoch, 0, 0, 0]) != 0 {
            return Err("console admission");
        }
        console = true;
        for (slot, (role, va)) in [(BLK, BLK_VA), (NET, NET_VA)].into_iter().enumerate() {
            // SAFETY: The transport aperture lies inside a checked device
            // grant. Read only its identification registers before admission.
            let (magic, version, id) = if PCI {
                // The loader verifies the ID and BAR of each present device.
                // ID zero denies admission before any driver can use a BAR.
                (0x74726976, 2, if present[slot] { [2, 1][slot] } else { 0 })
            } else {
                unsafe {
                    let mmio = va as *const u32;
                    (
                        u64::from(mmio.read_volatile()),
                        u64::from(mmio.add(1).read_volatile()),
                        u64::from(mmio.add(2).read_volatile()),
                    )
                }
            };
            detail(format_args!(
                "GLENDA:DEVICE role={role} virtio={id} version={version}"
            ));
            debug(
                "Virtio",
                format_args!(
                    "{}  transport={}  version={}  device={}",
                    if role == BLK { "block" } else { "network" },
                    if PCI { "PCI" } else { "MMIO" },
                    version,
                    id
                ),
            );
            if host.manage(2, [epoch, va, magic | version << 32, id]) != Ok(role) {
                return Err(if role == BLK {
                    "root device unavailable"
                } else {
                    "network device unavailable"
                });
            }
        }
        // SAFETY: Only the selected, trusted block module receives this
        // queue's bus address and the pinned, coherent DMA volume.
        unsafe {
            (DEVICE as *mut u64).write(layout.start);
            (DEVICE as *mut u64).add(1).write(volume);
            (DEVICE as *mut u64).add(3).write(boot.clock_hz());
        }
        block = true;
        let capacity = host.block(3, layout.loan + 8 * M, 0);
        detail(format_args!("GLENDA:ROOT_DEVICE bytes={capacity}"));
        layout.check_capacity(bytes - (layout.start - base), capacity)?;
        status(
            "Storage",
            format_args!(
                "vda  {} MiB  |  virtio-blk  |  checking ext4 journal",
                capacity / (M as i64)
            ),
        );
        if remote::begin(host)? {
            return Ok(());
        }
        host.session(epoch, &mut persona)
    })();
    // Attempt independent shutdown steps even if another device is stuck.
    // A rejected drain keeps the arena pinned and management charged.
    let timer = if persona && outcome.is_err() {
        machine::stop_timer()
    } else {
        Ok(())
    };
    let net_failed = persona && host.call(NET, 4, [0; 4]) != 0;
    let block_failed = block && host.block(7, 0, 0) != 0;
    let hangup_failed = console && host.call(7, 5, [epoch, 0, 0, 0]) != 0;
    if timer.is_err() || net_failed || block_failed || hangup_failed {
        log(format_args!(
            "GLENDA:STOP_FAILED timer={timer:?} net={net_failed} block={block_failed} console={hangup_failed} outcome={outcome:?}"
        ));
        timer?;
        return Err(if net_failed {
            "network reset"
        } else if block_failed {
            "block reset"
        } else {
            "console hangup"
        });
    }
    // After entering the persona an error may leave other user roots live.
    if persona {
        outcome?;
    }
    host.vm.lock().finish()?;
    host.manage(4, [epoch, 0, 0, 0])?;
    if let Err(error) = outcome {
        log(format_args!(
            "GLENDA:BOOT_ABORTED epoch={epoch} bytes={}",
            host.vm.lock().free_bytes()
        ));
        return Err(error);
    }
    detail(format_args!(
        "GLENDA:MEMORY_RETURNED bytes={}",
        host.vm.lock().free_bytes()
    ));
    status(
        "Shutdown",
        format_args!("User processes reaped and service memory released"),
    );
    log(format_args!("GLENDA:ENVIRONMENT_REAPED"));
    machine::shutdown()
}

impl Host {
    fn block(&self, op: u64, off: u64, size: u64) -> i64 {
        // SAFETY: Only used on the boot CPU with no overlapping request.
        unsafe {
            (DEVICE as *mut u64).add(2).write(size);
        }
        let result = self.call(BLK, op, [off, 0, 0, 0]);
        if result < 0 {
            log(format_args!(
                "GLENDA:BLOCK_ERROR op={op} offset={off} bytes={size} status={result}"
            ));
        }
        if result == -110 && (4..=6).contains(&op) {
            // SAFETY: The block service is stopped. Its control page is
            // separate from the quarantined queue and DMA volume.
            let (hz, ticks, gap, samples) = unsafe {
                let words = DEVICE as *const u64;
                (
                    words.add(3).read(),
                    words.add(5).read(),
                    words.add(6).read(),
                    words.add(7).read(),
                )
            };
            log(format_args!(
                "GLENDA:BLOCK_TIMEOUT op={op} hz={hz} ticks={ticks} max_gap_ticks={gap} samples={samples}"
            ));
        }
        result
    }

    fn checkpoint(&self, unmount: bool) -> Reply {
        self.sync_stats.lock().active = true;
        let start = machine::ticks();
        let status = self.call(5, if unmount { 2 } else { 4 }, [0; 4]);
        let elapsed = machine::ticks().wrapping_sub(start);
        {
            let mut stats = self.sync_stats.lock();
            stats.active = false;
            stats.count += 1;
            stats.ticks = stats.ticks.saturating_add(elapsed);
        }
        if status != 0 || unmount || show_details() {
            log(format_args!("GLENDA:FLUSH status={status}"));
        }
        if status != 0 {
            return Err(status);
        }
        Ok(0)
    }

    fn manage(&self, op: u64, args: [u64; 4]) -> Result<u64, &'static str> {
        let r = self.call(SYSTEM, op, args);
        if r < 0 || (op == 1 && r == 0) || (op >= 3 && r != 0) {
            log(format_args!("GLENDA:MANAGEMENT op={op} status={r}"));
            return Err("resident authority");
        }
        // SAFETY: SYSTEM has stopped, its private page cannot be reused
        // until this validation and publication have completed.
        let p = unsafe { &*(control(SYSTEM) as *const Record) };
        if op == 4 {
            for caller in &METHOD {
                for rights in caller {
                    rights.store(0, Relaxed);
                }
            }
            return Ok(0);
        }
        let n = p[64] as usize;
        if n == 0 || n > 24 {
            return Err("invalid grant list");
        }
        let list = &p[65..65 + 3 * n];
        let mut seen = [0_u32; N];
        for edge in list.as_chunks::<3>().0 {
            let (from, to, mask) = (edge[0] as usize, edge[1] as usize, edge[2]);
            // Authenticated build-time maxima and independently issued
            // runtime grants must agree. Neither source can widen the other.
            if self.approved.binary_search(edge).is_err()
                || self.entries[from] == 0
                || self.entries[to] == 0
                || mask == 0
                || mask & 1 != 0
                || seen[from] & (1 << to) != 0
                || METHOD[from][to].load(Relaxed) != 0
            {
                return Err("invalid service grant");
            }
            seen[from] |= 1 << to;
        }
        // Never publish a prefix of a malformed list.
        for edge in list.as_chunks::<3>().0 {
            METHOD[edge[0] as usize][edge[1] as usize].store(edge[2], Relaxed);
        }
        if op == 3
            && self
                .approved
                .iter()
                .any(|&[from, to, mask]| METHOD[from as usize][to as usize].load(Relaxed) != mask)
        {
            return Err("incomplete resident grants");
        }
        Ok(r as u64)
    }

    fn session(&self, epoch: u64, persona: &mut bool) -> Result<(), &'static str> {
        for off in (0..self.layout.volume).step_by(LIMIT as usize) {
            if self.block(4, off, LIMIT) != LIMIT as i64 {
                return Err("volume read");
            }
        }
        let result = self.call(5, 1, [0; 4]);
        detail(format_args!("GLENDA:JOURNAL status={result}"));
        if result != 0 {
            return Err("volume replay");
        }
        let mount = self.call(4, 1, [0; 4]);
        detail(format_args!("GLENDA:MOUNT root={mount}"));
        if mount != 2 {
            return Err("root mount");
        }
        self.manage(3, [epoch, self.layout.volume, mount as u64, 0])?;
        status(
            "VFS",
            format_args!("Mounted /dev/vda on / (ext4, read-write)"),
        );
        status(
            "Network",
            format_args!("virtio-net ready, loopback and eth0 available"),
        );
        detail(format_args!("GLENDA:ROOT_AUTHORIZED epoch={epoch}"));
        *persona = true;
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64"))]
        let mut group = parallel::Group::new(self);
        let mut op = 1;
        let mut args = [0; 4];
        let mut armed = false;
        let mut copied = 0_u64;
        let mut idle = 0_u64;
        let mut previous = None;
        let mut sleeping = 0_u64;
        let mut running = 0_u64;
        let mut switches = 0_u64;
        let mut timers = 0_u64;
        loop {
            self.transfer(false);
            let result = self.call(ENV, op, args);
            self.transfer(true);
            match result {
                0 => (),
                1 => {
                    machine::stop_timer()?;
                    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64"))]
                    group.finish(self);
                    if let Some(r) = self.remote.lock().as_mut() {
                        r.finish(self.scale.hz())?;
                    }
                    detail(format_args!("GLENDA:USER_COW faults={copied}"));
                    detail(format_args!("GLENDA:IDLE waits={idle}"));
                    self.checkpoint(true).map_err(|_| "final checkpoint")?;
                    let stats = self.sync_stats.lock();
                    let [read, write, flush] = stats.driver.map(|t| self.scale.nanos(t));
                    detail(format_args!(
                        "GLENDA:SYNC_STATS count={} barriers={} total_ns={} read_ns={read} write_ns={write} flush_ns={flush}",
                        stats.count,
                        stats.barriers,
                        self.scale.nanos(stats.ticks)
                    ));
                    return Ok(());
                }
                2 => {
                    // The persona caps I/O waits at 1 ms and extends pure
                    // sleep to 5 ms. Never exceed its earliest deadline.
                    // The boot CPU owns the timer and all services are stopped.
                    // SAFETY: The caller suspended after writing its reply.
                    let next = unsafe { (control(ENV) as *const u64).add(8).read() };
                    let delta = next.saturating_sub(self.nanos()).min(5_000_000);
                    if delta > 10_000 {
                        let ticks = self.scale.ticks_ceil(delta);
                        let start = machine::ticks();
                        let deadline = start.saturating_add(ticks);
                        machine::arm_timer(deadline)?;
                        machine::wait_until_timer(deadline)?;
                        sleeping += machine::ticks().wrapping_sub(start);
                        self.idle_ticks.store(sleeping, Relaxed);
                        timers += 1;
                        self.timers.store(timers, Relaxed);
                        previous = None;
                        armed = false;
                        idle += 1;
                    }
                    op = 3;
                    args = [0; 4];
                    continue;
                }
                #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64"))]
                3 => {
                    (op, args) = parallel::Group::pending();
                    if !matches!(op, 2 | 4) {
                        return Err("invalid pending peer trap");
                    }
                    continue;
                }
                error => {
                    log(format_args!("GLENDA:DISPATCH op={op} error={error}"));
                    return Err("environment dispatch");
                }
            }
            let slot = self.slot.load(Relaxed) as usize;
            if previous != Some(slot) {
                switches += 1;
                self.switches.store(switches, Relaxed);
                previous = Some(slot);
            }
            let root = self.vm.lock().resume_root();
            let mut users = CONTEXTS.lock();
            let ctx = &mut users[slot];
            if ctx.root != root || ctx.saved != 0 {
                return Err("context/root mismatch");
            }
            if slot != 1
                && ctx.root == users[1].root
                && let Some(r) = self.remote.lock().as_mut()
            {
                let delivered = r.select(&mut self.vm.lock(), &mut users[slot])?;
                args = [0; 4];
                op = if delivered { 2 } else { 3 };
                continue;
            }
            // A syscall must not refresh the running budget. The timer
            // remains pending while IRQs are masked on a service stack.
            if !armed {
                let deadline = machine::ticks() + self.scale.hz() / 100;
                machine::arm_timer(deadline)?;
                #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64"))]
                group.arm(deadline);
                armed = true;
            }
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64"))]
            let mut batch = if group.offered(self.scale.hz()) {
                drop(users);
                let result = group.run(self, slot, root, &mut copied)?;
                users = CONTEXTS.lock();
                result
            } else {
                None
            };
            #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64")))]
            let mut batch: Option<(Trap, u64)> = None;
            let frame = &mut users[slot].frame;
            let trap = loop {
                let (trap, elapsed) = batch.take().unwrap_or_else(|| {
                    let start = machine::ticks();
                    // SAFETY: The private root and pinned user frame correspond
                    // to the selected, stopped thread. All peers are stopped.
                    let trap = unsafe { tasks::run(frame, root) };
                    (trap, machine::ticks().wrapping_sub(start))
                });
                running += elapsed;
                self.user_ticks.store(running, Relaxed);
                let Trap::Fault {
                    address,
                    write: true,
                    execute: false,
                } = trap
                else {
                    break trap;
                };
                // A resolved write fault changes no user register or
                // scheduling decision. Retry the faulting instruction under
                // the same timer budget, after republishing the checked root.
                let mut vm = self.vm.lock();
                let Ok(private) = vm.cow(address & !(PAGE - 1)) else {
                    break trap;
                };
                if vm.resume_root() != root {
                    return Err("CoW changed private root");
                }
                copied += u64::from(private);
            };
            args = [0; 4];
            op = match trap {
                Trap::Syscall => 2,
                Trap::Timer => {
                    timers += 1;
                    self.timers.store(timers, Relaxed);
                    armed = false;
                    3
                }
                Trap::Fault {
                    address,
                    write,
                    execute,
                } => {
                    log(format_args!(
                        "GLENDA:FAULT slot={slot} pc={:#x} sp={:#x} addr={address:#x} write={write} execute={execute}",
                        frame.pc,
                        frame.sp()
                    ));
                    args = [address, write as u64, execute as u64, 0];
                    4
                }
                Trap::Exception { cause, value } => {
                    log(format_args!(
                        "GLENDA:EXCEPTION slot={slot} pc={:#x} cause={cause:#x} value={value:#x}",
                        frame.pc
                    ));
                    args = [value, 0, 0, cause];
                    4
                }
            };
        }
    }

    fn transfer(&self, save: bool) {
        let mut users = CONTEXTS.lock();
        let ctx = &mut users[self.slot.load(Relaxed) as usize];
        // SAFETY: No outstanding control-page reference across an entry.
        let p = unsafe { &mut *(control(ENV) as *mut Record) };
        if save {
            ctx.frame.regs.copy_from_slice(&p[32..64]);
            ctx.frame.pc = p[64];
            ctx.frame.tls = p[65];
            ctx.frame.flags = p[66];
            #[cfg(target_arch = "x86_64")]
            {
                ctx.frame.gs = p[67];
                let x = &mut ctx.frame.xstate.0;
                x[..64].copy_from_slice(&p[69..133]);
                x[64] = p[68] & 7;
                x[72..104].copy_from_slice(&p[256..288]);
            }
            #[cfg(target_arch = "loongarch64")]
            {
                ctx.frame.fcsr = p[68] as u32;
                for (i, reg) in ctx.frame.fp.iter_mut().enumerate() {
                    reg[..2].copy_from_slice(&p[69 + 2 * i..71 + 2 * i]);
                    if ctx.frame.lasx != 0 {
                        reg[2..].copy_from_slice(&p[256 + 2 * i..258 + 2 * i]);
                    }
                }
                ctx.frame.fcc = core::array::from_fn(|i| ((p[68] >> (32 + i)) & 1) as u8);
            }
            #[cfg(target_arch = "riscv64")]
            {
                ctx.frame.fcsr = p[68] as u32 & 255;
                ctx.frame.fp.copy_from_slice(&p[69..101]);
            }
            #[cfg(target_arch = "aarch64")]
            {
                ctx.frame.fpsr = p[68] as u32;
                ctx.frame.fpcr = (p[68] >> 32) as u32;
                ctx.frame.fp.as_flattened_mut().copy_from_slice(&p[69..133]);
            }
        } else {
            p[21] = self.slot.load(Relaxed);
            p[22..26].copy_from_slice(&ctx.identity);
            p[32..64].copy_from_slice(&ctx.frame.regs);
            p[64] = ctx.frame.pc;
            p[65] = ctx.frame.tls;
            p[66] = ctx.frame.flags;
            #[cfg(target_arch = "x86_64")]
            {
                p[67] = ctx.frame.gs;
                let x = &ctx.frame.xstate.0;
                p[68] = x[64];
                p[69..133].copy_from_slice(&x[..64]);
                p[256..288].copy_from_slice(&x[72..104]);
            }
            #[cfg(target_arch = "loongarch64")]
            {
                p[255] = ctx.frame.lasx;
                p[68] = u64::from(ctx.frame.fcsr);
                for (i, f) in ctx.frame.fcc.iter().enumerate() {
                    p[68] |= u64::from(*f & 1) << (32 + i);
                }
                // Keep the existing LSX lanes and the credential words in
                // place. The upper halves use the ISA-specific XSAVE area.
                for (i, reg) in ctx.frame.fp.iter().enumerate() {
                    p[69 + 2 * i..71 + 2 * i].copy_from_slice(&reg[..2]);
                    if ctx.frame.lasx != 0 {
                        p[256 + 2 * i..258 + 2 * i].copy_from_slice(&reg[2..]);
                    }
                }
            }
            #[cfg(target_arch = "riscv64")]
            {
                p[68] = ctx.frame.fcsr.into();
                p[69..101].copy_from_slice(&ctx.frame.fp);
            }
            #[cfg(target_arch = "aarch64")]
            {
                p[68] = u64::from(ctx.frame.fpsr) | (u64::from(ctx.frame.fpcr) << 32);
                p[69..133].copy_from_slice(ctx.frame.fp.as_flattened());
            }
        }
    }

    fn call(&self, h: u64, op: u64, args: [u64; 4]) -> i64 {
        if h >= ROLES.len() as u64 || self.entries[h as usize] == 0 {
            return -38;
        }
        if self.active.fetch_or(1 << h, Relaxed) & (1 << h) != 0 {
            return -35;
        }
        let caller = self.owner.swap(h, Relaxed);
        let bank = control(h);
        let argument = if matches!(h, 1 | BLK) {
            args[0]
        } else {
            let slot = self.slot.load(Relaxed);
            // SAFETY: These distinct private pages are mapped RW/NX, and
            // the synchronous caller has suspended until its loan returns.
            let p = unsafe { &mut *(bank as *mut Record) };
            p[0] = gate as *const () as u64;
            p[1] = machine::MACHINE.into();
            p[2] = LOAN;
            p[3] = LIMIT;
            p[4..8].copy_from_slice(&args);
            if caller != 0 {
                // SAFETY: A caller has an initialized control page.
                let src = unsafe { &*(control(caller) as *const Record) };
                p[8..19].copy_from_slice(&src[8..19]);
                p[26..31].copy_from_slice(&src[26..31]);
                if matches!(h, 4 | 9) {
                    let end = 161 + src[160].min(64) as usize;
                    p[160..end].copy_from_slice(&src[160..end]);
                }
            }
            if matches!(h, 3 | 4 | 9 | ENV) {
                p[19] = crate::sources::wall_ns() / 1_000_000_000;
            }
            p[20] = 0;
            if h == SYSTEM {
                p[28] = self.layout.end() - self.layout.start;
                p[29] = self.layout.volume;
            }
            if h == 3 || h == 5 {
                p[31] = DIRTY + self.layout.bitmap();
            }
            if h == 3 {
                p[0] = self.layout.volume_va;
                p[1] = self.layout.volume;
                p[20] = DIRTY;
            }
            if h == 9 {
                p[32] = EXTRA;
                p[33] = 16 * M;
            }
            if h == 15 {
                p[26] = EXTRA + 16 * M;
                p[27] = 8 * M;
            }
            if h == 19 {
                p[26] = EXTRA + 24 * M;
                p[27] = 2 * M;
                p[28] = self.dma_net;
            }
            if h == 5 {
                p[20] = DIRTY;
                p[26] = self.layout.volume_va;
                p[27] = self.layout.volume;
            }
            if h == ENV {
                p[31] = self
                    .approved_file
                    .as_ref()
                    .filter(|f| !self.embedded || f.bytes == 2 << 20)
                    .map_or(0, |f| f.inode);
            }
            p[21] = slot;
            p[22..26].copy_from_slice(&CONTEXTS.lock()[slot as usize].identity);
            bank
        };
        // SAFETY: Executable code was materialized from the approved
        // package. The active mask guards this subject's private stack.
        let r = unsafe {
            glenda_leaf_call(self.entries[h as usize], bank + STRIDE - PAGE, op, argument)
        };
        if caller != 0 && !matches!(h, 1 | 5 | BLK) {
            // SAFETY: The callee has stopped. Only the output and metadata
            // portion of the call record is copied to its unique caller.
            unsafe {
                ptr::copy_nonoverlapping(
                    (bank as *const u64).add(7),
                    (control(caller) as *mut u64).add(7),
                    12,
                );
            }
        }
        self.owner.store(caller, Relaxed);
        self.active.fetch_and(!(1 << h), Relaxed);
        r as i64
    }

    fn nanos(&self) -> u64 {
        self.scale.nanos(machine::ticks())
    }

    fn mechanism(&self, op: u64, [a, b, c, d]: [u64; 4]) -> Reply {
        match op {
            1 => self.vm.lock().map(a, b, c, d).map(|()| 0),
            2 => self.vm.lock().unmap(a, b).map(|()| 0),
            3 if d > 1 => {
                if !(1..SLOTS as u64).contains(&c) {
                    return Err(-22);
                }
                let src = CONTEXTS.lock()[c as usize].root;
                if src == 0 {
                    return Err(-22);
                }
                self.vm.lock().alias_shared(a, b, src, d).map(|()| 0)
            }
            3 => self.vm.lock().protect(a, b, c, d == 1).map(|()| 0),
            4 | 5 => {
                if b > LIMIT || c > LIMIT - b {
                    return Err(-14);
                }
                // SAFETY: This exclusive subloan is bounded by the pinned
                // data mapping and ends before control returns to caller.
                let buf =
                    unsafe { core::slice::from_raw_parts_mut((LOAN + b) as *mut u8, c as usize) };
                // d=1 populates a new shared file view. d=1+owner
                // propagates successful VFS writes into existing views.
                let target = if op == 4 && d > 1 {
                    let slot = (d - 1) as usize;
                    let root = CONTEXTS.lock().get(slot).ok_or(-22)?.root;
                    if root == 0 {
                        return Err(-22);
                    }
                    Some(root)
                } else {
                    None
                };
                let mut vm = self.vm.lock();
                if op == 4 {
                    let populate = if d == 1 { Some(vm.root()) } else { target };
                    vm.write(a, buf, populate)?;
                } else {
                    if d == 1 {
                        return vm.writeback(a, buf);
                    }
                    vm.read(a, buf, false)?;
                }
                Ok(0)
            }
            6 => self.vm.lock().gap(a, b, c),
            7 => Ok(self.nanos()),
            8 if (1..=7).contains(&a) && b | c | d == 0 => {
                let mut packed = 0;
                for i in 0..a {
                    match uart_get() {
                        Ok(byte) => packed |= byte << (8 * i),
                        Err(-11) if i > 0 => return Ok(packed | (i << 56)),
                        Err(e) => return Err(e),
                    }
                }
                Ok(packed | (a << 56))
            }
            9 if c == 1 && d == 0 && (1..=7).contains(&b) && a >> (8 * b) == 0 => {
                for i in 0..b {
                    machine::put((a >> (8 * i)) as u8);
                }
                Ok(b)
            }
            9 if c == 0 && d == 0 && (1..=4096).contains(&b) && a <= LIMIT - b => {
                // SAFETY: The console owns this bounded synchronous read
                // loan. No producer can resume until the last byte is sent.
                let data =
                    unsafe { core::slice::from_raw_parts((LOAN + a) as *const u8, b as usize) };
                for &byte in data {
                    machine::put(byte);
                }
                Ok(b)
            }
            8 | 9 => Err(-22),
            10 => {
                if a > LIMIT || b > LIMIT - a {
                    return Err(-14);
                }
                // SAFETY: Exclusive subloan within the shared data mapping.
                let buf =
                    unsafe { core::slice::from_raw_parts_mut((LOAN + a) as *mut u8, b as usize) };
                crate::sources::random(buf)?;
                Ok(b)
            }
            12 => Ok(crate::sources::wall_ns()),
            11 => {
                crate::platform::trace(format_args!(
                    "GLENDA:TRACE t={} a={a} b={b:#x} c={c:#x} d={d:#x}",
                    self.slot.load(Relaxed)
                ));
                Ok(0)
            }
            #[cfg(target_arch = "riscv64")]
            27 => match a {
                0 => Ok(sbi_rt::get_mvendorid() as u64),
                1 => Ok(sbi_rt::get_marchid() as u64),
                2 => Ok(sbi_rt::get_mimpid() as u64),
                3 => Ok(self.scale.hz()),
                4 => {
                    // All runnable user contexts share this hart.
                    machine::publish_code(0, 0);
                    Ok(0)
                }
                _ => Err(-22),
            },
            13..=18 => self.context(op, a, b, c, d),
            19 => self.checkpoint(false),
            20 => match a {
                0 => Ok(self.vm.lock().total_bytes()),
                1 => Ok(self.vm.lock().free_bytes()),
                4 => Ok(1),
                5 => Ok(self.layout.volume),
                6 | 7 => {
                    let data = if self.embedded {
                        if a == 6 {
                            "glenda.log=audit init=/worker"
                        } else {
                            "/worker"
                        }
                    } else if a == 6 {
                        options().text
                    } else {
                        options().init.unwrap_or("")
                    };
                    if data.len() > LIMIT as usize {
                        return Err(-22);
                    }
                    // SAFETY: The command line was bounded and copied out of
                    // firmware memory. This operation exclusively lends the
                    // control page's data window to the owner for this call.
                    unsafe { ptr::copy_nonoverlapping(data.as_ptr(), LOAN as *mut u8, data.len()) };
                    Ok(data.len() as u64)
                }
                8 => Ok(u64::from(
                    options().trace_syscalls
                        || self.embedded
                            && self
                                .approved_file
                                .as_ref()
                                .is_some_and(|f| f.bytes == 126 << 20),
                )),
                10 => Ok(u64::from(show_details())),
                11 => {
                    // SAFETY: The current service owns the data loan. The UUID
                    // is immutable for this boot and smaller than the loan.
                    unsafe { ptr::copy_nonoverlapping(self.boot_id.as_ptr(), LOAN as *mut u8, 16) };
                    Ok(16)
                }
                9 => {
                    // Linux /proc/stat reports USER_HZ (100 Hz) irrespective
                    // of the platform clock or timer frequency. There is one
                    // dispatch CPU. Time outside user mode and WFI belongs
                    // to the kernel and its resident services.
                    let total = crate::platform::elapsed_ticks();
                    let user = self.user_ticks.load(Relaxed);
                    let idle = self.idle_ticks.load(Relaxed);
                    let system = total.saturating_sub(user).saturating_sub(idle);
                    let fields = [
                        self.scale.nanos(user) / 10_000_000,
                        self.scale.nanos(system) / 10_000_000,
                        self.scale.nanos(idle) / 10_000_000,
                        self.timers.load(Relaxed),
                        self.switches.load(Relaxed),
                        self.boot_seconds,
                    ];
                    // SAFETY: The data window holds at least a page. This
                    // synchronous snapshot is smaller and the guest is stopped.
                    unsafe {
                        ptr::copy_nonoverlapping(fields.as_ptr(), LOAN as *mut u64, fields.len())
                    };
                    Ok(core::mem::size_of_val(&fields) as u64)
                }
                _ => Err(-22),
            },
            22 => {
                if a > LIMIT {
                    return Err(-22);
                }
                // SAFETY: The suspended caller lent the entire data window.
                let buf = unsafe { core::slice::from_raw_parts_mut(LOAN as *mut u8, a as usize) };
                Ok(crate::platform::diagnostics(buf, b != 0))
            }
            25 => {
                if a > 256 || b > LIMIT - a || c > 2 {
                    return Err(-22);
                }
                // SAFETY: A bounded diagnostic read of the suspended
                // subject's current loan. Protocol records never contain
                // the task environment or the contents of a user write.
                let bytes =
                    unsafe { core::slice::from_raw_parts(LOAN as *const u8, (a + b) as usize) };
                let slot = self.slot.load(Relaxed);
                let pid = CONTEXTS.lock()[slot as usize].identity[0];
                let path = diagnostic_text(&bytes[..a as usize]);
                let detail = if c == 1 {
                    bytes[a as usize..]
                        .split(|&i| i == 0)
                        .nth(1)
                        .map(diagnostic_text)
                        .unwrap_or("")
                } else {
                    ""
                };
                if pid == 1 && c == 0 {
                    status("Linux", format_args!("Starting PID 1  {}", path));
                } else if pid == 1 && c == 2 {
                    debug("ELF", format_args!("PID 1 interpreter  {}", path));
                }
                if d == 1 || show_details() {
                    crate::platform::trace(format_args!(
                        "GLENDA:IMAGE slot={slot} pid={pid} kind={c} path={path} detail={detail}"
                    ));
                }
                Ok(0)
            }
            26 => {
                glenda_committed(a, b);
                Ok(0)
            }
            23 if c == 1 => self.vm.lock().written(a, b).map(|()| 0),
            23 if c == 2 => {
                if !(1..=PAGE).contains(&b) || d != 0 {
                    return Err(-22);
                }
                // SAFETY: Operation 23 is exclusive to the Linux persona.
                // One byte per page uses at most the first page of its loan.
                let out = unsafe { core::slice::from_raw_parts_mut(LOAN as *mut u8, b as usize) };
                self.vm.lock().residency(a, out)
            }
            29 => self.vm.lock().segment(a, b, c, d),
            28 if b <= LIMIT && c == 0 && d == 0 => {
                // SAFETY: Only UnixFiles owns this synchronous output loan.
                let out = unsafe { core::slice::from_raw_parts_mut(LOAN as *mut u8, b as usize) };
                self.vm.lock().smaps(a, out)
            }
            23 if c == 16 && a == 0 && b == 0 && d == 0 => {
                // SAFETY: The Linux persona exclusively owns this page for
                // the duration of the gate call, as in residency above.
                let pairs = unsafe {
                    core::slice::from_raw_parts_mut(LOAN as *mut [u64; 2], PAGE as usize / 16)
                };
                self.vm.lock().mapped_ranges(pairs)
            }
            23 if c == 8 => self.vm.lock().lazy_free(a, b).map(|()| 0),
            23 if c == 4 => self.vm.lock().discard(a, b).map(|()| 0),
            23 => self.vm.lock().protection(a, b),
            30 => {
                let file = self.approved_file.as_ref().ok_or(-13)?;
                let slot = self.slot.load(Relaxed) as usize;
                let cx = CONTEXTS.lock();
                if slot != 1
                    || cx[slot].identity[0] != 1
                    || file.inode != d
                    || b != file.bytes
                    || c != file.access
                {
                    return Err(-13);
                }
                // SAFETY: Linux Persona owns the synchronous file read loan
                // until this call returns. The approved record is 192 bytes.
                let record = unsafe { &*(LOAN as *const [u8; 192]) };
                if record != &file.record {
                    return Err(-13);
                }
                self.vm.lock().admit_file(cx[slot].root, a, file)
            }
            24 => self.vm.lock().reserve_zero(a, b).map(|()| 0),
            21 => {
                if a > self.layout.volume || b > LIMIT {
                    return Err(-22);
                }
                let n = b.min(self.layout.volume - a);
                // SAFETY: Synchronous read-only copy between distinct
                // pinned grants. No DMA is outstanding while the FS runs.
                unsafe {
                    ptr::copy_nonoverlapping(
                        (self.layout.volume_va + a) as *const u8,
                        LOAN as *mut u8,
                        n as usize,
                    );
                }
                Ok(n)
            }
            _ => Err(-38),
        }
    }

    fn context(&self, op: u64, a: u64, b: u64, c: u64, d: u64) -> Reply {
        let n = self.slot.load(Relaxed) as usize;
        if matches!(op, 13 | 16 | 17) && !(1..SLOTS as u64).contains(&a) {
            return Err(-22);
        }
        self.transfer(true);
        {
            let mut users = CONTEXTS.lock();
            let mut vm = self.vm.lock();
            match op {
                13 => {
                    if b > 1 || c != 0 || d != 0 {
                        return Err(-22);
                    }
                    if users[n].saved != 0 || users[a as usize].root != 0 {
                        return Err(-16);
                    }
                    users[a as usize] = Context {
                        // CLONE_VM borrows the same translation root. The
                        // new slot still owns its own registers and TLS.
                        root: if b == 1 { users[n].root } else { vm.fork()? },
                        ..users[n]
                    };
                }
                14 => {
                    if users[n].saved != 0 {
                        return Err(-16);
                    }
                    let root = vm.empty()?;
                    vm.select(root)?;
                    users[n].saved = users[n].root;
                    users[n].root = root;
                }
                15 => {
                    if users[n].saved == 0 {
                        return Err(-22);
                    }
                    let old = users[n].saved;
                    if a == 0 {
                        vm.select(old)?;
                        vm.destroy(users[n].root)?;
                        users[n].root = old;
                    } else if !other_owner(&users, n, old) {
                        vm.destroy(old)?;
                    }
                    users[n].saved = 0;
                }
                16 => {
                    let target = users[a as usize];
                    if n == a as usize || target.saved != 0 || target.root == 0 {
                        return Err(-22);
                    }
                    if !other_owner(&users, a as usize, target.root) {
                        vm.destroy(target.root)?;
                    }
                    users[a as usize] = EMPTY;
                }
                17 => {
                    if users[n].saved != 0 {
                        return Err(-16);
                    }
                    vm.select(users[a as usize].root)?;
                    self.slot.store(a, Relaxed);
                }
                18 => users[n].identity = [a, b, c, d],
                _ => return Err(-38),
            }
        }
        self.transfer(false);
        Ok(0)
    }
}

fn diagnostic_text(s: &[u8]) -> &str {
    if s.len() <= 256 && s.iter().all(|byte| byte.is_ascii_graphic()) {
        core::str::from_utf8(s).unwrap_or("?")
    } else {
        "?"
    }
}

// Stable observation point for the hardware debugger. At entry the
// device has acknowledged the commit barrier. No checkpoint has begun.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn glenda_committed(sequence: u64, blocks: u64) {
    if show_details() {
        crate::platform::trace(format_args!("GLENDA:COMMIT seq={sequence} blocks={blocks}"));
    }
}

#[cfg(target_arch = "x86_64")]
pub(super) fn uart_get() -> Reply {
    machine::serial_read().map(u64::from).ok_or(-11)
}

#[cfg(not(target_arch = "x86_64"))]
pub(super) fn uart_get() -> Reply {
    // SAFETY: The validated diagnostic UART is device memory, privately
    // polled on the boot CPU. Empty reads never consume a data register.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        {
            if ((UART + 24) as *const u32).read_volatile() & 16 != 0 {
                return Err(-11);
            }
            Ok(((UART as *const u32).read_volatile() & 255).into())
        }
        #[cfg(any(target_arch = "riscv64", target_arch = "loongarch64"))]
        {
            #[cfg(target_arch = "loongarch64")]
            const UART: u64 = crate::platform::UART + 0x1e0;
            if ((UART + 5) as *const u8).read_volatile() & 1 == 0 {
                return Err(-11);
            }
            Ok((UART as *const u8).read_volatile().into())
        }
    }
}

extern "C" fn gate(h: u64, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let host = HOST.get().unwrap_or_else(|| fail("gateway before boot"));
    let caller = host.owner.load(Relaxed);
    if h == 0 {
        if !(caller == ENV && op == 30 && host.approved_file.is_some())
            && !matches!((caller,op),(ENV,1..=7|10..=20|22..=25|27|29)|(5,26)|(7,8|9)|(10,7)|(9,10|21|28)|(24,7|20)|(14,7|12)|(15,7|10))
        {
            return (-13_i64) as u64;
        }
        return host
            .mechanism(op, [a, b, c, d])
            .unwrap_or_else(|e| e as u64);
    }
    // The boot supervisor can only initialize its four management services.
    // All I/O and environment calls require a confirmed session grant.
    let bootstrap = caller == SYSTEM
        && op < 64
        && host
            .approved
            .iter()
            .any(|&[from, to, mask]| from == SYSTEM && to == h && mask & (1 << op) != 0);
    if !bootstrap
        && (caller >= N as u64
            || h >= N as u64
            || op >= 64
            || METHOD[caller as usize][h as usize].load(Relaxed) & (1 << op) == 0)
    {
        log(format_args!("GLENDA:DENIED from={caller} to={h} op={op}"));
        return (-13_i64) as u64;
    }
    if host.embedded && matches!(h, BLK | NET) {
        // Loopback-only namespace. The approved network service uses its
        // regular smoltcp stack. Its external port is disconnected, never
        // handed the control-plane NIC or allowed to send Ethernet frames.
        return match (caller, h, op) {
            (15, NET, 1) => 0x0100_0000_0002,
            (15, NET, 2) => (-11i64) as u64,
            (15, NET, 5) => 0,
            _ => (-19i64) as u64,
        };
    }
    if caller == 5 && h == BLK && (4..=6).contains(&op) {
        let start = machine::ticks();
        let status = host.block(op, a, b);
        let elapsed = machine::ticks().wrapping_sub(start);
        let mut stats = host.sync_stats.lock();
        if stats.active {
            let total = &mut stats.driver[(op - 4) as usize];
            *total = total.saturating_add(elapsed);
            stats.barriers += u64::from(op == 6 && status == 0);
        }
        return status as u64;
    }
    if caller == 4 && h == 3 && matches!(op, 6..=14 | 17 | 19 | 20) {
        let r = host.call(5, 3, [0; 4]);
        if r != 0 {
            return r as u64;
        }
    }
    host.call(h, op, [a, b, c, d]) as u64
}
