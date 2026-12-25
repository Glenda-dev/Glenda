//! The selected platform presents one already mapped boot record, a private
//! stack per CPU and a diagnostic UART alias established by the EFI adapter.

use crate::{machine, paging::Tables};
use core::{
    fmt::{self, Write},
    panic::PanicInfo,
    ptr,
};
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
struct Diagnostics {
    bytes: [u8; LOG_BYTES],
    len: usize,
}
impl Write for Diagnostics {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(LOG_BYTES - self.len);
        self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}
static DIAGNOSTICS: Mutex<Diagnostics> = Mutex::new(Diagnostics {
    bytes: [0; LOG_BYTES],
    len: 0,
});

pub fn diagnostics(out: &mut [u8], clear: bool) -> u64 {
    let mut log = DIAGNOSTICS.lock();
    let n = out.len().min(log.len);
    out[..n].copy_from_slice(&log.bytes[log.len - n..log.len]);
    if clear {
        log.len = 0;
    }
    n as u64
}

pub fn log(args: fmt::Arguments) {
    if let Some(mut diag) = DIAGNOSTICS.try_lock() {
        let _ = diag.write_fmt(args);
        let _ = diag.write_char('\n');
    }
    trace(args)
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
    log(format_args!("GLENDA:ENTRY"));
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
        supported: glenda_core::ipc::native::CALL_FEATURE,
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
    if boot.first_pc() != BASE + 0x100 || boot.mode() != 1 || !machine::verify(&boot) {
        fail("platform mismatch");
    }
    log(format_args!("GLENDA:BOOTINFO"));
    let mut tables = Tables::new(&boot).unwrap_or_else(|e| fail(e));
    crate::user::prepare(boot, &mut tables).unwrap_or_else(|e| fail(e));
    crate::smp::prepare(boot, &mut tables).unwrap_or_else(|e| fail(e));
    machine::activate(tables.root, tables.low);
    if machine::root() != tables.root {
        fail("new translation root");
    }
    log(format_args!("GLENDA:ROOT"));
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
    glenda_core::ipc::exercise().unwrap_or_else(|_| fail("IPC lifecycle"));
    log(format_args!("GLENDA:IPC"));
    glenda_core::carrier::exercise().unwrap_or_else(|_| fail("carrier state transitions"));
    log(format_args!("GLENDA:CARRIER_CHECK"));
    glenda_go_runtime::exercise().unwrap_or_else(|reason| fail(reason));
    log(format_args!("GLENDA:GO_RUNTIME_CHECK"));
    crate::leaf::run(boot, arena).unwrap_or_else(|e| fail(e));
    crate::smp::start();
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
    if let Some(Reply(status, v0, v1)) = crate::carrier::dispatch(req) {
        // SAFETY: The checked register gateway lent this aligned result slot.
        unsafe {
            result.write([status as u64, v0, v1]);
        }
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
