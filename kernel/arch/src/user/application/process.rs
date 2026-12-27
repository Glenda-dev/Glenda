//! Transactional image replacement and single-node fork. The stopped task
//! retains its old image until all ELF, startup and service checks succeed.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Image {
    pub images: [u64; 4],
    pub epoch: u64,
    pub client: u64,
    pub unix: bool,
    pub len: u64,
    pub thread_entry: u64,
    pub signal_entry: u64,
}

// Process IDs are monotonically allocated in this boot. Image generations
// survive fork, whereas operation numbers always have a new client scope.
pub(super) fn client(pid: u64, epoch: u64) -> u64 {
    debug_assert!((1..=64).contains(&pid) && epoch < 1 << 56);
    (pid - 1) << 56 | epoch
}
pub(super) struct Task {
    pub address: Address,
    pub image: Image,
    pub objects: objects::Objects,
}

static TASKS: [Mutex<Option<Task>>; 64] = [const { Mutex::new(None) }; 64];
pub(super) fn task(id: u64) -> MutexGuard<'static, Option<Task>> {
    TASKS[(id - 1) as usize].lock()
}
// Never block on a task while holding a reader lease: its service
// owner can be draining the very same reader before changing the map.
pub(super) fn can_invoke(id: u64, root: u64, pc: u64) -> bool {
    TASKS[(id - 1) as usize].try_lock().is_some_and(|g| {
        g.as_ref()
            .is_some_and(|t| t.address.root == root && t.address.permits(pc, 1, 4))
    })
}
pub(super) fn active() -> MutexGuard<'static, Option<Task>> {
    task(threads::pid())
}
pub(super) fn meta() -> Image {
    active()
        .as_ref()
        .unwrap_or_else(|| fail("native execution binding"))
        .image
}
pub(super) fn root() -> u64 {
    active()
        .as_ref()
        .unwrap_or_else(|| fail("native address binding"))
        .address
        .root
}
struct Replacement {
    task: Task,
    frame: Frame,
    mapping: Mapping,
}
struct Subject {
    pid: u64,
    tid: u64,
    window: u64,
    run: u64,
}
impl Subject {
    fn local(tid: u64) -> Self {
        Self {
            pid: threads::pid(),
            tid,
            window: 1,
            run: 1,
        }
    }
}
static NEXT: Mutex<Option<Replacement>> = Mutex::new(None);

fn prepare(
    app: &Process,
    path: &[u8],
    epoch: u64,
    args: &[u8],
    env: &[u8],
    subject: Subject,
) -> Result<Replacement> {
    let fat = app.root.get(path)?;
    if fat.get(6) != Some(&4) {
        return Err("native executable requires four slices");
    }
    let main = glenda_module::select_elf(fat, machine::MACHINE, true)?;
    let img = Program::parse(main, machine::MACHINE, 0x400000)?;
    // This profile is covered by the validated startup root digest. Only
    // its named /init may use Unix without an approved interpreter.
    let static_musl = path == b"init"
        && app.providers
        && !app.go_runtime
        && app.root.get(b"etc/glenda/runtime") == Ok(b"musl-static-v1\n")
        && app.root.get(b"etc/glenda/services") == Ok(b"unix-v1\n");
    let unix = img.interpreter.is_some() || static_musl;
    let mut interpreter = &[][..];
    let (mut thread_entry, mut signal_entry) = (0, 0);
    let mut mem = Address::new()?;
    // A static Go executable has no interpreter or DSO arena. Its BSS
    // (including the standard library's DRBG storage) may occupy that VA.
    let end = if app.go_runtime && subject.pid == 1 && !unix {
        0x3400000
    } else {
        0x2000000
    };
    mem.image(&img, 0x10000, end, false)?;
    let pc = if app.go_smp {
        thread_entry = img.static_go_thread(main)?;
        img.entry
    } else if static_musl {
        (thread_entry, signal_entry) = img.static_musl(main)?;
        img.entry
    } else if let Some(path) = img.interpreter {
        interpreter = load(app.root, path)?;
        let ld = Program::parse(interpreter, machine::MACHINE, 0x2000000)?;
        if ld.interpreter.is_some() || ld.bias == 0 || ld.entry == ld.bias {
            return Err("invalid native interpreter");
        }
        thread_entry = ld
            .exported_entry(interpreter, "__glenda_thread_start")
            .unwrap_or(0);
        signal_entry = ld
            .exported_entry(interpreter, "__glenda_signal_start")
            .unwrap_or(0);
        mem.image(&ld, 0x2000000, 0x2400000, true)?;
        ld.entry
    } else {
        if img.entry == img.bias {
            return Err("native program has no entry");
        }
        img.entry
    };
    mem.install(SP - (2 << 20), 2 << 20, 3)?;
    mem.install(SP, 0x40000, 3)?;
    let client = client(subject.pid, epoch);
    if app.go_runtime && client == 1 && !unix {
        mem.install(MAP_BASE, NODE_HEAP_BYTES, 3)?;
    } else {
        mem.install(HEAP, HEAP_BYTES, 3)?;
    }
    if app.go_runtime && client == 1 && !unix && app.root.get(b"etc/glenda/fabric.bin").is_ok() {
        let &[id @ 1..=3] = app.root.get(b"etc/glenda/node")? else {
            return Err("missing RNIC owner");
        };
        mem.install_rnic(u64::from(id))?;
    }
    let len = launch::block(&mut mem, app.root, unix, client, args, env)?;
    let mapping = launch::assigned_window(
        &mut mem,
        app.boot,
        subject.tid,
        RX,
        epoch,
        subject.window,
        subject.run,
    )?;
    mem.seal(0, 0x3400000)?;
    let images = [
        main.as_ptr() as u64,
        main.len() as u64,
        if interpreter.is_empty() {
            0
        } else {
            interpreter.as_ptr() as u64
        },
        interpreter.len() as u64,
    ];
    let image = Image {
        images,
        unix,
        len,
        epoch,
        client,
        thread_entry,
        signal_entry,
    };
    let task = Task {
        image,
        address: mem,
        objects: objects::Objects::new(),
    };
    Ok(Replacement {
        task,
        mapping,
        frame: entry_frame(pc, SP, [GNA, len, SEND_HANDLE, RX]),
    })
}

pub(super) fn launch(app: &Process) -> Result<()> {
    let args = app.root.get(b"etc/glenda/argv").unwrap_or(b"/init\0");
    let env = app.root.get(b"etc/glenda/env").unwrap_or_default();
    let first = prepare(app, b"init", 1, args, env, Subject::local(1))?;
    let pc = first.frame.pc;
    let Image {
        len, unix, images, ..
    } = first.task.image;
    let interpreted = images[3] != 0;
    let user_root = first.task.address.root;
    *task(1) = Some(first.task);
    threads::install(1, first.mapping, 0, 1)?;
    if app.go_runtime && unix {
        return Err("native Go runtime requires a static image");
    }
    if unix || app.go_runtime {
        crate::sources::initialize(app.boot)?;
        #[cfg(target_arch = "x86_64")]
        machine::enable_user_tls()?;
    }
    log(format_args!(
        "GLENDA:NATIVE machine={} GNA1={len} B2={SEND_HANDLE:#x} entry={pc:#x} interpreter={interpreted}",
        machine::MACHINE
    ));
    threads::run(app, first.frame, user_root)
}

pub(super) fn exec(app: &Process, a: u64, b: u64, c: u64, d: u64) -> u64 {
    if !app.providers
        || b == 0
        || b > 4095
        || !(9..=16384).contains(&d)
        || !app.service.owns(a, b)
        || !app.service.owns(c, d)
    {
        return errno(14);
    }
    // SAFETY: The signed adapter owns these initialized bytes. It stays
    // stopped until prepare has made a private copy of every launch field.
    let (path, block) = unsafe {
        (
            core::slice::from_raw_parts(a as *const u8, b as usize),
            core::slice::from_raw_parts(c as *const u8, d as usize),
        )
    };
    let header = read(block, 0);
    let argc = header as u32 as usize;
    let envc = (header >> 32) as usize;
    if !path.starts_with(b"/")
        || path.contains(&0)
        || argc == 0
        || argc + envc > 256
        || !block.ends_with(&[0])
        || block[8..].iter().filter(|&&v| v == 0).count() != argc + envc
    {
        return errno(22);
    }
    let Some(split) = block[8..]
        .iter()
        .enumerate()
        .filter(|(_, v)| **v == 0)
        .nth(argc - 1)
        .map(|(i, _)| 9 + i)
    else {
        return errno(22);
    };
    let Some(epoch) = meta().epoch.checked_add(1).filter(|&v| v < 1 << 56) else {
        return errno(75);
    };
    let tid = threads::current();
    let mut slot = NEXT.lock();
    if slot.is_some() {
        return errno(16);
    }
    let staged = prepare(
        app,
        path,
        epoch,
        &block[8..split],
        &block[split..],
        Subject::local(threads::logical(tid)),
    );
    let status = match staged {
        Ok(new) => match resident::exec(threads::pid(), tid) {
            Ok(()) => {
                *slot = Some(new);
                0
            }
            Err(e) => e as u64,
        },
        Err("missing rootfs file") => errno(2),
        Err("startup RAM exhausted") => errno(12),
        Err(e) => {
            log(format_args!("native exec: {e}"));
            errno(8)
        }
    };
    machine::publish_user(root());
    status
}

/// The syscall has left every service stack and no old queue borrow remains.
pub(super) fn commit(frame: &mut Frame) -> Result<bool> {
    let Some(next) = NEXT.lock().take() else {
        return Ok(false);
    };
    let tid = threads::current();
    let mut guard = threads::endpoint(tid);
    let mut endpoint = guard.take().ok_or("exec endpoint")?;
    endpoint
        .pair
        .retire_application()
        .map_err(|_| "exec endpoint retirement")?;
    *guard = Some(Endpoint {
        mapping: next.mapping,
        pair: threads::authorize(endpoint.pair.restart().map_err(|_| "exec channel")?)?,
    });
    memory::detach();
    threads::retire_receipts(threads::logical(tid));
    let meta = next.task.image;
    let old = active().replace(next.task);
    drop(old);
    *frame = next.frame;
    threads::reset(tid);
    machine::publish_user(root());
    log(format_args!(
        "GLENDA:EXEC pid={} tid={} epoch={} entry={:#x}",
        threads::pid(),
        threads::logical(tid),
        meta.epoch,
        frame.pc
    ));
    Ok(true)
}

/// Prepare the separately approved, static application. The target has a
/// fresh local IPC epoch and must not run the program entry a second time.
pub(super) fn attach_application(app: &Process, target: bool) -> Result<()> {
    if !app.go_runtime || !app.providers || threads::pid() != 1 || task(2).is_some() {
        return Err("application owner");
    }
    let epoch = if target { 2 } else { 1 };
    let slot = Subject {
        pid: 2,
        tid: 2,
        window: epoch,
        run: epoch,
    };
    let mut child = prepare(app, b"bin/work", 1, b"/bin/work\0", b"", slot)?;
    if child.task.image.unix {
        return Err("expected static native application");
    }
    context::baseline(&mut child.frame);
    threads::attach(child.mapping, child.frame, epoch, target)?;
    *task(2) = Some(child.task);
    Ok(())
}

/// Keep the master and the signed network authority in separate tasks.
pub(super) fn web_executable(app: &Process) -> (&'static [u8], &'static [u8]) {
    if app.root.get(b"etc/glenda/web-libc") == Ok(b"libc-move-v1\n") {
        (b"usr/bin/libc-move", b"libc-move\0")
    } else {
        (b"usr/sbin/nginx", b"nginx\0")
    }
}

/// On B the interpreter entry is never released. Only a subsequently
/// validated process image can replace this stopped reservation.
pub(super) fn attach_web(app: &Process, target: bool) -> Result<()> {
    if !app.go_runtime || !app.providers || threads::pid() != 1 || task(2).is_some() {
        return Err("web authority");
    }
    let epoch = if target { 2 } else { 1 };
    let slot = Subject {
        pid: 2,
        tid: 2,
        window: epoch,
        run: epoch,
    };
    let (path, argv) = web_executable(app);
    let mut child = prepare(app, path, 1, argv, b"", slot)?;
    if !child.task.image.unix || child.task.image.thread_entry == 0 {
        return Err("missing web interpreter");
    }
    resident::fork(2, 2).map_err(|e| {
        log(format_args!("GLENDA:WEB create master errno={e}"));
        "web process identity"
    })?;
    if app.root.get(b"etc/glenda/web-move").is_ok() {
        context::baseline(&mut child.frame);
    }
    threads::attach(child.mapping, child.frame, epoch, target)?;
    *task(2) = Some(child.task);
    Ok(())
}

/// Rebuild local, immutable executable mappings and fresh B2 windows. No
/// dynamic linker or worker entry is executed on the destination.
pub(super) fn web_worker(app: &Process, info: &[[u64; 8]; 4]) -> Result<()> {
    if threads::pid() != 1 || task(3).is_some() || info[0] != threads::web::info(2)? {
        return Err("web worker owner");
    }
    let (path, argv) = web_executable(app);
    let mut worker = prepare(
        app,
        path,
        1,
        argv,
        b"",
        Subject {
            pid: 3,
            tid: 3,
            window: 2,
            run: 2,
        },
    )?;
    let mem = &mut worker.task.address;
    let mut windows = [None, None];
    for tid in 4..=5 {
        let rx = 0x80000 + (tid - 2) * 12 * PAGE;
        let [id, flags, entry, _, binding, _, _, _] = info[(tid - 2) as usize];
        if id != tid
            || flags as u32 as u64 != tid
            || !matches!(flags >> 32, 2 | 3)
            || binding != rx + 8 * PAGE
            || !mem.permits(entry, 1, 4)
        {
            return Err("web pool identity");
        }
        windows[(tid - 4) as usize] =
            Some(launch::assigned_window(mem, app.boot, tid, rx, 1, 2, 2)?);
    }
    mem.seal(0, BIG)?;
    if info[1] != [3, 3, 0, 0, BINDING, INITIAL_TP, SP - (2 << 20), 2 << 20] {
        return Err("web event identity");
    }
    resident::bind(2, 2, 1)?;
    let registration = (|| {
        resident::fork(3, 3).map_err(|_| "web worker process")?;
        resident::bind(3, 3, 2)?;
        for tid in 4..=5 {
            resident::thread(tid).map_err(|_| "web pool identity")?;
        }
        Ok(())
    })();
    resident::bind(1, 1, 0)?;
    registration?;
    threads::web::target(3, info[1], worker.mapping)?;
    for (i, w) in windows.into_iter().enumerate() {
        threads::web::target(4 + i as u64, info[i + 2], w.unwrap())?;
    }
    *task(3) = Some(worker.task);
    Ok(())
}
