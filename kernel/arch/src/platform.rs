//! The selected platform presents one already mapped boot record, a private
//! stack per CPU and a diagnostic UART alias established by the EFI adapter.

use crate::log_buffer::LogBuffer;
use crate::{machine, paging::Tables};
use core::{
    fmt::{self, Write},
    panic::PanicInfo,
    ptr,
};
use glenda_boot_options::{Level, Options};
use glenda_core::cspace::Space;
use glenda_core::{
    boot::{BootInfo, Entry, MAX_BYTES},
    invoke::{
        ADMIN, Context, DENIED, INVALID, INVOKE, NO_CALL, NO_METHOD, Reply, Request, SELF, SPACE,
        WRONG_TYPE,
    },
};
use spin::{Mutex, Once};
pub(crate) static INITIAL: Mutex<Space<256>> = Mutex::new(Space::new(1));

pub const BASE: u64 = 0xffff_ffff_8000_0000;
pub const UART: u64 = BASE + 0x7000_0000;
pub const RX_WRITER: u64 = BASE + 0x7100_0000;
static SYSTEM: Once<BootInfo<'static>> = Once::new();
static mut SNAPSHOT: [u8; MAX_BYTES] = [0; MAX_BYTES];

struct Console;
impl Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                machine::put(b'\r');
            }
            machine::put(byte);
        }
        Ok(())
    }
}

const LOG_BYTES: usize = 16384;
static DIAGNOSTICS: Mutex<LogBuffer<LOG_BYTES>> = Mutex::new(LogBuffer::new());
static BOOT_PAGE: Once<[u8; glenda_boot_options::PAGE]> = Once::new();
static SETTINGS: Once<Options<'static>> = Once::new();
static CLOCK: Once<(u64, u64)> = Once::new();

pub fn diagnostics(out: &mut [u8], clear: bool) -> u64 {
    DIAGNOSTICS.lock().last(out, clear) as u64
}

fn remember(args: fmt::Arguments) {
    if let Some(mut diag) = DIAGNOSTICS.try_lock() {
        let _ = diag.write_fmt(args);
        let _ = diag.write_char('\n');
    }
}

pub fn log(args: fmt::Arguments) {
    remember(args);
    trace(args)
}

pub fn options() -> &'static Options<'static> {
    SETTINGS
        .get()
        .expect("kernel command line before boot validation")
}

fn read_options(boot: &BootInfo<'_>, va: u64, bytes: u64) -> Result<(), &'static str> {
    const TRAILER: usize = MAX_BYTES - glenda_boot_options::PAGE;
    // The GBI1 record ends before the optional trailer. An older loader
    // may supply a smaller allocation and therefore no trailer at all.
    let page = BOOT_PAGE.call_once(|| {
        let mut page = [0; glenda_boot_options::PAGE];
        if bytes <= TRAILER as u64
            && boot.memory().any(|r| {
                r.kind == glenda_core::boot::BOOT_DATA
                    && r.va == va
                    && r.flags & 7 == 1
                    && r.bytes >= MAX_BYTES as u64
            })
        {
            // SAFETY: The verified read-only range covers the complete
            // page. Snapshot once before changing the translation root.
            unsafe {
                ptr::copy_nonoverlapping(
                    (va as *const u8).add(TRAILER),
                    page.as_mut_ptr(),
                    page.len(),
                )
            }
        }
        page
    });
    let options = glenda_boot_options::decode(page)?;
    SETTINGS.call_once(|| options);
    CLOCK.call_once(|| (machine::ticks(), boot.clock_hz()));
    Ok(())
}

/// Machine-readable startup records remain available through klogctl.
/// Verbose and audit boots also stream them to the serial terminal.
pub fn show_details() -> bool {
    matches!(options().level, Level::Verbose | Level::Audit)
}

pub fn detail(args: fmt::Arguments) {
    remember(args);
    if show_details() {
        trace(args)
    }
}

pub fn elapsed_ticks() -> u64 {
    machine::ticks().wrapping_sub(CLOCK.get().expect("no boot clock").0)
}

pub fn status(area: &str, args: fmt::Arguments) {
    if matches!(options().level, Level::Quiet | Level::Audit) {
        return;
    }
    let &(start, hz) = CLOCK.get().expect("no boot clock");
    let ms = machine::ticks().saturating_sub(start).saturating_mul(1000) / hz;
    log(format_args!(
        "[{:>5}.{:03}] {:<9} {}",
        ms / 1000,
        ms % 1000,
        area,
        args
    ));
}

pub fn debug(area: &str, args: fmt::Arguments) {
    if options().level == Level::Verbose {
        status(area, args)
    }
}

pub fn trace(args: fmt::Arguments) {
    let _ = Console.write_fmt(args);
    let _ = Console.write_char('\n');
}

pub fn fail(reason: &'static str) -> ! {
    log(format_args!("GLENDA:FAIL {reason}"));
    machine::shutdown()
}

pub fn report_panic(info: &PanicInfo<'_>) -> ! {
    log(format_args!("GLENDA:FAIL {info}"));
    machine::shutdown()
}

#[unsafe(no_mangle)]
extern "C" fn glenda_fault(cause: u64, pc: u64, value: u64) -> ! {
    log(format_args!(
        "GLENDA:FAIL trap cause={cause:#x} pc={pc:#x} value={value:#x}"
    ));
    machine::shutdown()
}

unsafe extern "C" {
    fn glenda_invoke();
}

/// Called once from the no-return assembly entry with the incoming SP saved.
#[unsafe(no_mangle)]
extern "C" fn glenda_boot(va: u64, bytes: u64, magic: u64, hwid: u64, sp: u64) -> ! {

    let entry = Entry {
        va,
        bytes,
        magic,
        hwid,
        machine: machine::MACHINE,
        pc: BASE,
        sp,
        root_pa: machine::root(),
        page_shift: 12,
        va_bits: machine::BITS,
        supported: {
            #[cfg(target_arch = "aarch64")]
            let host = machine::hypervisor::supported() | (1 << 10);
            #[cfg(not(target_arch = "aarch64"))]
            let host = 0;
            glenda_core::ipc::native::CALL_FEATURE | host | (1 << 9) | (1 << 10)
        },
    };
    if entry.check().is_err() || va != BASE + 0x1000_0000 {
        fail("register arguments");
    }
    let snapshot = ptr::addr_of_mut!(SNAPSHOT).cast::<u8>();
    // SAFETY: This platform always maps the fixed, 1 MiB BootData area and
    // the disjoint kernel BSS before entry. No secondary CPU or service can
    // run yet. The only write to SNAPSHOT precedes its immutable publication.
    let data = unsafe {
        ptr::copy_nonoverlapping(va as *const u8, snapshot, bytes as usize);
        core::slice::from_raw_parts(snapshot, bytes as usize)
    };
    let boot = BootInfo::parse(data, entry).unwrap_or_else(|error| {
        log(format_args!("GBI1 {error:?}"));
        fail("invalid boot record")
    });
    crate::hardware::initialize(&boot, va, bytes).unwrap_or_else(|e| fail(e));
    log(format_args!("GLENDA:ENTRY"));
    if boot.first_pc() != BASE + 0x100 || boot.mode() != 1 || !machine::verify(&boot) {
        fail("platform mismatch");
    }
    #[cfg(target_arch = "loongarch64")]
    crate::hardware::register_power_root(machine::root());
    read_options(&boot, va, bytes).unwrap_or_else(|e| fail(e));
    let arch = match machine::MACHINE {
        62 => "AMD64",
        183 => "ARM64",
        243 => "RV64",
        258 => "LoongArch64",
        _ => "unknown",
    };
    status(
        "Glenda",
        format_args!(
            "{}  |  UEFI  |  {} CPU(s)  |  {} Hz timer",
            arch,
            boot.cpu_count(),
            boot.clock_hz()
        ),
    );
    crate::hardware::report(&boot);
    log(format_args!("GLENDA:BOOTINFO"));
    let available = boot
        .memory()
        .filter(|r| r.kind == glenda_core::boot::FREE)
        .map(|r| r.bytes)
        .sum::<u64>();
    status(
        "Memory",
        format_args!(
            "{} MiB available in {} memory regions, 4 KiB pages",
            available >> 20,
            boot.memory().count()
        ),
    );
    debug(
        "Firmware",
        format_args!(
            "GBI1 {} bytes, boot CPU {}, {} module records",
            bytes,
            hwid,
            boot.modules().count()
        ),
    );
    let mut tables = Tables::new(&boot).unwrap_or_else(|e| fail(e));
    crate::user::prepare(boot, &mut tables).unwrap_or_else(|e| fail(e));
    crate::smp::prepare(boot, &mut tables).unwrap_or_else(|e| fail(e));
    #[cfg(target_arch = "loongarch64")]
    {
        machine::install_refill(&boot);
        crate::hardware::register_power_root(tables.root);
    }
    machine::activate(tables.root, tables.low);
    if machine::root() != tables.root {
        fail("new translation root");
    }
    log(format_args!("GLENDA:ROOT"));
    debug(
        "Paging",
        format_args!(
            "Activated {}-bit virtual addressing, {} MiB direct map",
            machine::BITS,
            tables.mapped >> 20
        ),
    );
    log(format_args!(
        "root={:#x} direct_bytes={} cpus={}",
        tables.root,
        tables.mapped,
        boot.cpu_count()
    ));
    crate::leaf::prepare(&boot, tables).unwrap_or_else(|e| fail(e));
    boot.install_first(&mut INITIAL.lock())
        .unwrap_or_else(|_| fail("initial capability capacity"));
    SYSTEM.call_once(|| boot);
    // SAFETY: Exclusive before launch. The parser checked the contiguous
    // window extents and disjointness. Only the new private alias writes RX.
    unsafe {
        ptr::write_bytes(boot.tx() as *mut u8, 0, boot.window_bytes() as usize);
        let rx =
            core::slice::from_raw_parts_mut(RX_WRITER as *mut u8, boot.window_bytes() as usize);
        if boot
            .initialize_rx(rx, glenda_invoke as *const () as u64)
            .is_err()
        {
            fail("bad RX");
        }
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
    crate::preempt::begin(&boot).unwrap_or_else(|e| fail(e));
    machine::launch(&boot)
}

fn read_word(va: u64) -> u64 {
    // SAFETY: All callers use constant, aligned offsets in the validated RX
    // mapping. No Rust reference to the private writer survives publication.
    unsafe { (va as *const u64).read_volatile() }
}

#[unsafe(no_mangle)]
extern "C" fn glenda_first_main(thread: u64, space: u64, tx: u64, rx: u64) -> ! {
    let boot = SYSTEM.get().expect("first subject before global entry");
    if (thread, space, tx, rx) != (SELF, SPACE, boot.tx(), boot.rx())
        || read_word(rx) != 0x0000_0001_3152_5147
        || read_word(rx + 256) != 0x0000_0001_3154_5347
        || read_word(rx + 264) != thread
        || read_word(rx + 272) != space
    {
        fail("first subject");
    }
    let admin = read_word(rx + 296);
    let count = read_word(rx + 328);
    let entry = read_word(rx + 376);
    if admin != ADMIN || count == 0 || entry != glenda_invoke as *const () as u64 {
        fail("initial grants");
    }
    log(format_args!("GLENDA:STARTINFO"));
    let initial = crate::smp::scheduler::Initial::enter();
    let mut schedulers = [0u64; glenda_core::boot::MAX_CPUS];
    let mut grant = None;
    let mut arena = (0, 0, 0);
    let mut start = 0;
    while start < count {
        let n = (count - start).min(10);
        if machine::invoke(entry, INVOKE, admin, 0x401, [start, 10, 0, 0]) != Reply(0, n, count)
            || read_word(rx + 1024) != 0x0000_0001_3143_4947
            || read_word(rx + 1032) != 0x401 | (32 + 96 * n) << 32 | n << 48
        {
            fail("BootGet");
        }
        for i in 0..n {
            let record = rx + 1056 + 96 * i;
            let ty = (read_word(record) >> 16) & 0xffff;
            let h = read_word(record + 16);
            let rights = read_word(record + 24);
            let base = read_word(record + 32);
            if read_word(record) & 0xffff == 6 {
                let id = read_word(record + 8) as usize;
                if id >= schedulers.len() || schedulers[id] != 0 || h == 0 {
                    fail("scheduler grant identity");
                }
                schedulers[id] = h;
            }
            if read_word(record)&0xffff == 3 {
                let id=read_word(record+8);
                let m=boot.modules().find(|m|u64::from(m.id)==id).unwrap_or_else(||fail("BootItem ID"));
                if ty!=2 || m.flags!=1 || m.pa!=base || read_word(record+40)!=m.bytes ||
                    read_word(record+48)!=u64::from(m.kind) || rights&32==0 {
                    fail("BootItem delivery");
                }
            }
            if ty == 1
                && read_word(record) & 0xffff == 1
                && rights & 0x21b == 0x21b
                && read_word(record + 40) >= 4096
                && machine::DIRECT
                    .checked_add(base)
                    .and_then(|va| va.checked_add(4096))
                    .is_some_and(|end| end <= boot.image_va())
            {
                grant = Some((h, base));
                let size = read_word(record + 40);
                if size > arena.2 {
                    arena = (h, base, size);
                }
            }
            if machine::invoke(entry, INVOKE, h, 1, [0; 4]) != Reply(0, ty, rights) {
                fail("Query");
            }
        }
        start += n;
    }
    crate::smp::scheduler::verify(boot, entry, &schedulers, false);
    for (number, h, method, expected) in [
        (0, 0, 0, NO_CALL),
        (INVOKE, 0, 0xff, NO_METHOD),
        (INVOKE, admin, 0x101, WRONG_TYPE),
        (INVOKE, space, 0x401, DENIED),
        (INVOKE, space, (1 << 32) | 1, INVALID),
    ] {
        if machine::invoke(entry, number, h, method, [0; 4]) != Reply::error(expected) {
            fail("Invoke priority");
        }
    }
    let Reply(0, ns, hz) = machine::invoke(entry, INVOKE, space, 0x407, [0; 4]) else {
        fail("ReadClock");
    };
    if hz != boot.clock_hz() || ns == 0 {
        fail("clock calibration");
    }
    log(format_args!("GLENDA:INVOKE"));
    if glenda_core::cspace::exercise().is_err() {
        fail("capability lifecycle");
    }
    let (source, base) = grant.unwrap_or_else(|| fail("missing RAM grant"));
    let call = |h, op, args| machine::invoke(entry, INVOKE, h, op, args);
    let Reply(0, child, 0) = call(source, 3, [11, 0, 0, 0]) else {
        fail("Derive")
    };
    let Reply(0, leaf, 0) = call(child, 3, [1, 0, 0, 0]) else {
        fail("Derive child")
    };
    let Reply(-16, ticket, 0) = call(child, 5, [0; 4]) else {
        fail("Revoke")
    };
    if call(leaf, 1, [0; 4]) != Reply::error(-14)
        || call(SELF, 0x501, [ticket, 0, 0, 0]) != Reply(0, 1, 0)
        || call(SELF, 0x502, [ticket, 0, 0, 0]) != Reply(0, 0, 0)
        || call(SELF, 0x502, [ticket, 0, 0, 0]) != Reply::error(-6)
        || call(leaf, 1, [0; 4]) != Reply::error(-3)
    {
        fail("capability drain");
    }
    log(format_args!("GLENDA:CSPACE"));
    let lease = INITIAL
        .lock()
        .admit(source, 0x210)
        .unwrap_or_else(|_| fail("RAM lease"));
    // SAFETY: This first subject selected an aligned page of a BootGet RAM
    // grant before delegation or secondary startup. The root maps that page
    // exclusively as normal RW/NX RAM. No slice escapes exercise_ram.
    let page =
        unsafe { core::slice::from_raw_parts_mut((machine::DIRECT + base) as *mut u8, 4096) };
    glenda_core::untyped::exercise_ram(page, base).unwrap_or_else(|_| fail("RAM retype"));
    INITIAL
        .lock()
        .complete(lease)
        .unwrap_or_else(|_| fail("RAM release"));
    log(format_args!("GLENDA:RAM"));
    crate::smp::scheduler::window::run(boot, entry, &schedulers, arena);
    glenda_core::ipc::exercise().unwrap_or_else(|_| fail("IPC lifecycle"));
    log(format_args!("GLENDA:IPC"));
    glenda_core::carrier::exercise().unwrap_or_else(|_| fail("carrier state transitions"));
    log(format_args!("GLENDA:CARRIER_CHECK"));
    glenda_go_runtime::exercise().unwrap_or_else(|reason| fail(reason));
    log(format_args!("GLENDA:GO_RUNTIME_CHECK"));
    drop(initial);
    crate::leaf::run(boot, arena).unwrap_or_else(|e| fail(e));
    let initial = crate::smp::scheduler::Initial::enter();
    crate::smp::start();
    crate::smp::scheduler::verify(boot, entry, &schedulers, true);
    drop(initial);
    crate::user::enter()
}

#[unsafe(no_mangle)]
extern "C" fn glenda_dispatch(
    h: u64,
    method: u64,
    p0: u64,
    p1: u64,
    p2: u64,
    p3: u64,
    number: u64,
    result: *mut [u64; 3],
) {
    let boot = SYSTEM.get().expect("uninitialized invocation");
    let req = Request {
        number,
        handle: h,
        method,
        args: [p0, p1, p2, p3],
    };
    #[cfg(target_arch = "aarch64")]
    if let Some(service) = HOSTED_ACCESS.lock().as_ref() {
        let Reply(status, v0, v1) = service.invoke(req, boot, machine::ticks());
        // SAFETY: The gateway has reserved a private aligned result slot.
        unsafe {
            result.write([status as u64, v0, v1]);
        }
        return;
    }
    if let Some(Reply(status, v0, v1)) = crate::carrier::dispatch(req) {
        // SAFETY: The checked register gateway lent this aligned result slot.
        unsafe {
            result.write([status as u64, v0, v1]);
        }
        return;
    }
    if req.number == INVOKE && matches!(req.method as u32, 0x410..=0x417) {
        let Reply(status, v0, v1) = crate::smp::scheduler::invoke(boot, &mut INITIAL.lock(), req, result as u64);
        // SAFETY: The register gateway reserved the current result slot.
        unsafe { result.write([status as u64, v0, v1]) };
        return;
    }
    // SAFETY: The initial thread is the only writer to its private RX.Control.
    // The register gateway saves an aligned output slot on its private stack.
    unsafe {
        let control = &mut *((RX_WRITER + 1024) as *mut [u8; 1024]);
        let Reply(status, v0, v1) = boot.invoke(
            Context::First(&mut INITIAL.lock()),
            req,
            machine::ticks(),
            control,
        );
        result.write([status as u64, v0, v1]);
    }
}

/// # Safety
/// Only the first subject may transfer the selected RAM and CPU. Both
/// extents are disjoint, reserved and pinned until the final stage-2 TLBI.
#[cfg(target_arch = "aarch64")]
pub(crate) unsafe fn run_vm(
    boot: &BootInfo<'_>,
    cfg: machine::hypervisor::Config,
    monitor: &mut impl machine::hypervisor::Monitor,
) -> Result<machine::hypervisor::Stop, &'static str> {
    let mut lease = boot
        .lease_vm(&mut INITIAL.lock(), cfg.backing())
        .map_err(|_| "VM1 hardware lease")?;
    let launch = lease
        .consume(&INITIAL.lock())
        .map_err(|_| "VM1 stale hardware grant");
    let result = launch.and_then(|grant| {
        // SAFETY: The single-CPU startup owner has pinned these ranges.
        // Never hold the CSpace lock while invoking a guest or its monitor.
        unsafe { machine::hypervisor::launch(cfg, monitor, grant) }
    });
    lease
        .release(&mut INITIAL.lock())
        .map_err(|_| "VM1 lease settlement")?;
    result
}

#[cfg(target_arch = "aarch64")]
static HOSTED_ACCESS: Mutex<Option<glenda_core::carrier::HostedAccess>> = Mutex::new(None);

#[cfg(target_arch = "aarch64")]
pub(crate) fn with_hosted<T>(
    service: &glenda_core::carrier::Hosted,
    run: impl FnOnce() -> T,
) -> Result<T, &'static str> {
    let access = service.access().map_err(|_| "hosted inactive invocation")?;
    {
        let mut active = HOSTED_ACCESS.lock();
        if active.is_some() {
            return Err("hosted recursive invocation");
        }
        *active = Some(access);
    }
    let result = run();
    *HOSTED_ACCESS.lock() = None;
    Ok(result)
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    r#"
.globl glenda_hosted_invoke
glenda_hosted_invoke:
    msr daifset, #2
    sub sp, sp, #128
    stp x6, x7, [sp, #32]
    stp x9, x10, [sp, #48]
    stp x11, x12, [sp, #64]
    stp x13, x14, [sp, #80]
    stp x15, x17, [sp, #96]
    stp x18, x30, [sp, #112]
    mov x6, x8
    mov x7, sp
    bl glenda_hosted_dispatch
    ldp x0, x1, [sp]
    ldr x2, [sp, #16]
    ldp x6, x7, [sp, #32]
    ldp x9, x10, [sp, #48]
    ldp x11, x12, [sp, #64]
    ldp x13, x14, [sp, #80]
    ldp x15, x17, [sp, #96]
    ldp x18, x30, [sp, #112]
    add sp, sp, #128
    msr daifclr, #2
.globl glenda_hosted_ret
.hidden glenda_hosted_ret
glenda_hosted_ret:
    ret
"#
);

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C" fn glenda_hosted_dispatch(
    h: u64,
    method: u64,
    p0: u64,
    p1: u64,
    p2: u64,
    p3: u64,
    number: u64,
    result: *mut [u64; 3],
) {
    let req = Request {
        number,
        handle: h,
        method,
        args: [p0, p1, p2, p3],
    };
    let Reply(status, v0, v1) = HOSTED_ACCESS
        .lock()
        .as_ref()
        .map_or(Reply::error(DENIED), |s| {
            s.invoke(req, SYSTEM.get().expect("boot"), machine::ticks())
        });
    // SAFETY: The hosted gateway lent this aligned result slot.
    unsafe {
        result.write([status as u64, v0, v1]);
    }
}
