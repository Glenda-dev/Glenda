//! GNA1 and GUB1 carry only application handles and local thread decorations.
//! The caller identity in the endpoint remains authoritative.
use super::*;

const NAMED: &[(&str, &str, u64)] = &[
    ("rt.images", "glenda.runtime.Images@1.0.0", 1),
    ("rt.threads", "glenda.runtime.Threads@1.0.0", 2),
    ("unix.process", "glenda.unix.Process@1.0.0", 3),
    ("unix.clock", "glenda.unix.Clock@1.0.0", 4),
    ("unix.files", "glenda.unix.Files@1.0.0", 5),
    ("unix.memory", "glenda.unix.Memory@1.0.0", 6),
    ("unix.wait", "glenda.unix.Wait@1.0.0", 8),
    ("unix.socket", "glenda.unix.Socket@1.0.0", 9),
    ("rt.signals", "glenda.runtime.Signals@1.0.0", 10),
    ("unix.terminal", "glenda.unix.Terminal@1.0.0", 11),
    ("stdout", "glenda.unix.Files@1.0.0", 12),
    ("stderr", "glenda.unix.Files@1.0.0", 13),
    ("stdin", "glenda.unix.Files@1.0.0", 14),
    ("rt.ports", "glenda.event.PortFactory@1.0.0", 15),
];
const WAITS: &[(&str, &str, u64)] = &[
    ("wait.word", "glenda.wait.Word@1.0.0", 46),
    ("wait.ready", "glenda.wait.Ready@1.0.0", 47),
    ("wait.ports", "glenda.event.PortFactory@1.0.0", 48),
    ("wait.pipe", "glenda.wait.Pipe@1.0.0", 49),
];
const REMOTE: &[(&str, &str, u64)] = &[
    ("remote", "glenda.io.AsyncFileSystem@1.0.0", 42),
    ("results", "glenda.event.Port@1.0.0", 43),
    ("backup", "glenda.event.Port@1.0.0", 44),
];

// Only the signed node root may provision filesystem aliases. The app
// gets one named initial handle even when the process holds many aliases.
pub(super) fn fs_handles(root: Root<'_>) -> Result<u64> {
    match root.get(b"etc/glenda/fs-handles") {
        Err(_) => Ok(1),
        Ok(b) if b.len() == 8 && (1..=100_000).contains(&read(b, 0)) => Ok(read(b, 0)),
        _ => Err("filesystem handle assignment"),
    }
}
fn word(out: &mut [u8], at: usize, v: u64) {
    out[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn string(out: &mut [u8], at: usize, tail: &mut usize, v: &[u8]) -> Result<()> {
    if v.len() >= out.len().saturating_sub(*tail) || v.contains(&0) {
        return Err("GNA1 string capacity");
    }
    word(out, at, *tail as u64 | ((v.len() as u64) << 32));
    out[*tail..*tail + v.len()].copy_from_slice(v);
    *tail += v.len() + 1;
    Ok(())
}

pub(super) fn block(
    mem: &mut Address,
    root: Root<'_>,
    unix: bool,
    epoch: u64,
    args: &[u8],
    env: &[u8],
) -> Result<u64> {
    if !args.ends_with(&[0]) || (!env.is_empty() && !env.ends_with(&[0])) {
        return Err("unterminated argv or environment");
    }
    let fields = |b: u8| b == 0;
    let argc = args.iter().filter(|v| fields(**v)).count();
    let user_envc = env.iter().filter(|v| fields(**v)).count();
    let policy = policy::Policy::load(root)?;
    let runtime = root.get(b"etc/glenda/runtime");
    let go_smp = epoch == 1 && !unix && root.go_smp()?;
    let envc = user_envc + usize::from(go_smp);
    let caps = NAMED
        .iter()
        .filter(|entry| (unix || go_smp && go_smp::session(entry.2)) && policy.allows(entry.2));
    let managed =
        epoch == process::client(2, 1) && !unix && root.get(b"etc/glenda/application").is_ok();
    let migratable = unix
        && epoch != 1
        && policy.allows(8)
        && policy.allows(15)
        && root.get(b"etc/glenda/application") == Ok(b"nginx-v1\n")
        && matches!(root.get(b"etc/glenda/web-move"), Ok([12]));
    let waits = WAITS
        .iter()
        .filter(|entry| migratable && policy.allows(entry.2));
    let remote = REMOTE.iter().filter(|_| managed);
    let input = !managed && !go_smp && root.get(b"input").is_ok();
    let platform = go_smp || epoch == 1 && !unix && runtime == Ok(b"go-v1\n");
    let capc = caps.clone().count()
        + waits.clone().count()
        + remote.clone().count()
        + usize::from(input)
        + usize::from(platform);
    let mut tail = 64 + 8 * argc + 16 * envc + 24 * capc;
    if argc + envc > 256 || args.len() + env.len() > 16384 {
        return Err("GNA1 table capacity");
    }
    let page = mem.frozen_bytes(GNA, 6 * PAGE)?;
    for (i, value) in [
        0x31414e47,
        epoch,
        MAP_BASE,
        7,
        if platform { MAP_BASE } else { HEAP },
        if platform {
            NODE_HEAP_BYTES
        } else {
            HEAP_BYTES
        },
        argc as u64 | (envc as u64) << 32,
        capc as u64,
    ]
    .into_iter()
    .enumerate()
    {
        word(page, i * 8, value);
    }
    let mut at = 64;
    for arg in args.split(|b| *b == 0).take(argc) {
        string(page, at, &mut tail, arg)?;
        at += 8;
    }
    if go_smp {
        use core::fmt::Write;
        let mut ncpu = heapless::String::<20>::new();
        write!(&mut ncpu, "{}", crate::smp::native::execution_cpus())
            .map_err(|_| "Native CPU count")?;
        string(page, at, &mut tail, b"GLENDA_NCPU")?;
        string(page, at + 8, &mut tail, ncpu.as_bytes())?;
        at += 16;
    }
    for field in env.split(|b| *b == 0).take(user_envc) {
        let eq = field
            .iter()
            .position(|b| *b == b'=')
            .filter(|n| *n != 0)
            .ok_or("GNA1 environment")?;
        let key = &field[..eq];
        for offset in (64 + 8 * argc..at).step_by(16) {
            let base = u32::from_le_bytes(page[offset..offset + 4].try_into().unwrap()) as usize;
            if page[base..].starts_with(key) && page.get(base + eq) == Some(&0) {
                return Err("duplicate environment name");
            }
        }
        string(page, at, &mut tail, key)?;
        string(page, at + 8, &mut tail, &field[eq + 1..])?;
        at += 16;
    }
    for &(name, protocol, h) in caps
        .chain(waits)
        .chain(remote)
        .chain(input.then_some(&("input", "glenda.fs.File@1.0.0", 42)))
        .chain(platform.then_some(&("rt.platform", "glenda.platform.Target@1.0.0", 43)))
    {
        string(page, at, &mut tail, name.as_bytes())?;
        string(page, at + 8, &mut tail, protocol.as_bytes())?;
        let number = if managed && h == 42 {
            ((fs_handles(root)? - 1) << 32) | h
        } else {
            h
        };
        word(page, at + 16, number);
        at += 24;
    }
    Ok(tail as u64)
}

pub(super) fn window(
    mem: &mut Address,
    boot: &BootInfo<'_>,
    id: u64,
    base: u64,
    image: u64,
    window: u64,
) -> Result<Mapping> {
    assigned_window(mem, boot, id, base, image, window, 1)
}

pub(super) fn assigned_window(
    mem: &mut Address,
    boot: &BootInfo<'_>,
    id: u64,
    base: u64,
    image: u64,
    window: u64,
    run: u64,
) -> Result<Mapping> {
    let tx = base + 4 * PAGE;
    let bind = base + 8 * PAGE;
    mem.install(tx, PAGE, 3)?;
    let out = mem.write_page(base, 1)?;
    boot.initialize_user_rx(out, tx, base, UserRole::Sender)
        .map_err(|_| "native RX window")?;
    word(out, 24, window);
    let binding = mem.frozen_page(bind)?;
    for (i, v) in [
        0x131425547u64,
        64,
        id,
        run,
        SEND_HANDLE,
        base,
        window,
        image,
    ]
    .iter()
    .enumerate()
    {
        word(binding, i * 8, *v);
    }
    // GMV1 is a separate, tree-private opt-in record. GUB1 is unchanged.
    if id >= 2
        && let Some(app) = PROCESS.get()
        && app.go_runtime
        && app.root.get(b"etc/glenda/application") == Ok(b"nginx-v1\n")
        && let Ok([mask @ (4 | 12)]) = app.root.get(b"etc/glenda/web-move")
    {
        word(binding, 64, 0x131564d47);
        word(binding, 72, u64::from(*mask));
    }
    Ok(Mapping {
        root: mem.root,
        rx: mem.alias(base),
        tx: mem.alias(tx),
    })
}
