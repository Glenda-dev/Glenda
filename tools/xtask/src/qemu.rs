//! Only fixed platform adapters supply emulator options. Every launch has
//! private firmware variables and a fresh top-level QEMU process.
use crate::{
    config::{Isa, Plan},
    media::Media,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub enum Action {
    Run,
    Test,
    Debug {
        port: Option<u16>,
        uniprocessor: bool,
    },
}
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn block(cmd: &mut Command, id: &str, path: &Path, readonly: bool) {
    cmd.arg("-blockdev").arg(
        serde_json::json!({
            "driver":"raw","node-name":id,"read-only":readonly,
            "file":{"driver":"file","filename":path},
        })
        .to_string(),
    );
}

fn paused(child: &mut Child, socket: &Path) -> Result<()> {
    let start = Instant::now();
    let mut stream = loop {
        if let Ok(stream) = UnixStream::connect(socket) {
            break stream;
        }
        ensure!(
            child.try_wait()?.is_none(),
            "QEMU exited before opening debug endpoint"
        );
        ensure!(start.elapsed() < Duration::from_secs(8), "QMP timeout");
        thread::sleep(Duration::from_millis(25));
    };
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut input = BufReader::new(stream.try_clone()?);
    for command in [None, Some("qmp_capabilities"), Some("query-status")] {
        if let Some(name) = command {
            writeln!(stream, "{}", serde_json::json!({"execute":name}))?;
        }
        loop {
            let mut line = String::new();
            ensure!(input.read_line(&mut line)? > 0, "QMP closed");
            let reply: serde_json::Value = serde_json::from_str(&line)?;
            if reply.get("event").is_some() {
                continue;
            }
            ensure!(reply.get("error").is_none(), "QMP error {reply}");
            if command == Some("query-status") {
                ensure!(
                    reply["return"]["running"] == false
                        && matches!(
                            reply["return"]["status"].as_str(),
                            Some("prelaunch" | "paused")
                        ),
                    "QEMU did not pause at reset"
                );
            }
            break;
        }
    }
    Ok(())
}

pub fn launch(plan: &Plan, media: &Media, action: Action, alpine: bool) -> Result<()> {
    let isa = plan.isa();
    let reports = plan.output("reports");
    fs::create_dir_all(&reports)?;
    if matches!(action, Action::Test) {
        let prior = reports.join("boot.json");
        if prior.exists() {
            fs::remove_file(prior)?;
        }
    }
    let platform = isa.platform()?;
    let cfg = plan.config.qemu.as_ref();
    let x86 = isa == Isa::X86_64;
    let local = plan.root.join("target/x86-host/usr");
    let bundled = x86 && local.join("bin/qemu-system-x86_64").is_file();
    let edk = env::var_os("GLENDA_EDK2")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            if bundled {
                local.join("share/edk2")
            } else {
                "/usr/share/edk2".into()
            }
        });
    let ovmf = |key: &str, fallback: &str| {
        if x86 && let Some(path) = env::var_os(key) {
            return std::path::PathBuf::from(path);
        }
        edk.join(fallback)
    };
    let firmware = ovmf("GLENDA_OVMF_CODE", platform.firmware);
    let template = ovmf("GLENDA_OVMF_VARS", platform.vars);
    ensure!(
        template.is_file() && firmware.is_file(),
        "{} requires {} and {}",
        isa.name(),
        firmware.display(),
        template.display()
    );
    let temp = tempfile::tempdir_in(&reports)?;
    let vars = temp.path().join("vars.fd");
    fs::copy(template, &vars)?;
    let mut cmd = if bundled {
        let mut cmd = Command::new(local.join("bin/qemu-system-x86_64"));
        cmd.arg("-L").arg(local.join("share/qemu"));
        cmd
    } else {
        Command::new(format!("qemu-system-{}", isa.name()))
    };
    let (model, cpu) = match isa {
        Isa::X86_64 => {
            let accel = env::var("GLENDA_X86_ACCEL").unwrap_or_else(|_| "tcg".to_owned());
            ensure!(
                matches!(accel.as_str(), "tcg" | "kvm"),
                "unsupported x86 accelerator"
            );
            cmd.args(["-accel", &accel]);
            ("q35", if accel == "kvm" { "host" } else { "max" })
        }
        Isa::Aarch64 => (
            "virt,acpi=off,gic-version=3,secure=off,virtualization=off",
            "cortex-a72",
        ),
        Isa::Riscv64 => ("virt,acpi=off", "rv64"),
        Isa::Loongarch64 => ("virt,acpi=on", "la464"),
    };
    cmd.args([
        "-nodefaults",
        "-machine",
        &format!("{model},pflash0=code,pflash1=vars"),
        "-cpu",
        cpu,
        "-display",
        "none",
        "-monitor",
        "none",
        "-no-reboot",
        "-serial",
        "stdio",
    ])
    .arg("-smp")
    .arg(
        if matches!(
            action,
            Action::Debug {
                uniprocessor: true,
                ..
            }
        ) {
            1
        } else {
            cfg.and_then(|c| c.cpus).unwrap_or(if x86 { 1 } else { 4 })
        }
        .to_string(),
    )
    .arg("-m")
    .arg(cfg.and_then(|c| c.memory_mib).unwrap_or(2048).to_string());
    block(&mut cmd, "code", &firmware, true);
    block(&mut cmd, "vars", &vars, false);
    block(&mut cmd, "esp", &media.disk, true);
    cmd.args([
        "-device",
        "virtio-blk-pci,drive=esp,disable-legacy=on,bootindex=1",
    ]);
    if plan.config.modules.contains_key("linux-persona") {
        ensure!(alpine, "this product requires --alpine");
        cmd.args([
            "-object",
            "rng-random,id=entropy,filename=/dev/urandom",
            "-device",
            if x86 || isa == Isa::Loongarch64 {
                "virtio-rng-pci,rng=entropy,addr=0x6,disable-legacy=on"
            } else {
                "virtio-rng-device,rng=entropy,bus=virtio-mmio-bus.2"
            },
        ]);
    }
    if plan.config.modules.contains_key("virtio-net") {
        cmd.args([
            "-netdev",
            "user,id=net0",
            "-device",
            if x86 || isa == Isa::Loongarch64 {
                "virtio-net-pci,addr=0x5,disable-legacy=on,romfile=,netdev=net0,mac=52:54:00:12:34:56"
            } else {
                "virtio-net-device,bus=virtio-mmio-bus.1,netdev=net0,mac=52:54:00:12:34:56"
            },
        ]);
    }
    let (root_hash, first_block) = if alpine {
        use sha2::Digest;
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        let dir = plan.root.join("target/alpine").join(isa.name());
        let (manifest, base, expected) = if plan.config.modules.contains_key("linux-persona") {
            ("system/manifest.json", "system.ext4", "initial_sha256")
        } else {
            ("manifest.json", "base.ext4", "base_sha256")
        };
        let info: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(manifest)).with_context(|| {
                format!(
                    "prepare the baseline with python3 tools/alpine/fixtures.py {}",
                    isa.name()
                )
            })?)?;
        ensure!(
            info["arch"] == isa.name()
                && info["machine"] == isa.machine()
                && info["version"] == "3.25.1",
            "incorrect Alpine root"
        );
        let disk = temp.path().join("root.ext4");
        fs::copy(dir.join(base), &disk)?;
        let mut hasher = sha2::Sha256::new();
        std::io::copy(&mut File::open(&disk)?, &mut hasher)?;
        let hash = format!("{:x}", hasher.finalize());
        ensure!(info[expected] == hash, "damaged Alpine base volume");
        let mut first = [0; 4096];
        File::open(&disk)?.read_exact(&mut first)?;
        ensure!(first[1080..1082] == [0x53, 0xef], "missing ext4 superblock");
        fs::set_permissions(&disk, fs::Permissions::from_mode(0o600))?;
        block(&mut cmd, "root", &disk, false);
        if x86 || isa == Isa::Loongarch64 {
            cmd.args([
                "-device",
                "virtio-blk-pci,addr=0x4,drive=root,disable-legacy=on,serial=glenda-root",
            ]);
        } else {
            cmd.args([
                "-global",
                "virtio-mmio.force-legacy=false",
                "-device",
                "virtio-blk-device,bus=virtio-mmio-bus.0,drive=root,serial=glenda-root",
            ]);
        }
        println!(
            "Attached temporary {} Alpine disk, base SHA-256 {hash}",
            isa.name()
        );
        (Some(hash), Some(crate::digest(&first)))
    } else {
        (None, None)
    };
    let log = reports.join("boot.log");
    if matches!(action, Action::Test) {
        cmd.stdout(File::create(&log)?).stdin(Stdio::null());
    }
    let debug = if let Action::Debug { port: request, .. } = action {
        let socket = std::env::temp_dir();
        let qmp = tempfile::tempdir_in(socket)?;
        let address = TcpListener::bind(("127.0.0.1", request.unwrap_or(0)))?.local_addr()?;
        cmd.args([
            "-S",
            "-gdb",
            &format!("tcp:{address}"),
            "-qmp",
            &format!("unix:{}/qmp,server=on,wait=off", qmp.path().display()),
        ]);
        Some((address, qmp))
    } else {
        None
    };
    println!("QEMU {} / UEFI / {}", isa.name(), media.disk.display());
    let mut child = Process(cmd.spawn().context("start QEMU")?);
    if let Some((address, qmp)) = &debug {
        paused(&mut child.0, &qmp.path().join("qmp"))?;
        let symbols = &media.symbols[&isa];
        let entry = crate::archive::kernel(&fs::read(symbols)?, isa)?;
        println!(
            "QEMU stopped at firmware reset\n{}\n(gdb) target remote {address}\n(gdb) set schedule-multiple on\n(gdb) hbreak *{entry:#x}",
            symbols.display()
        );
    }
    let start = Instant::now();
    let status = loop {
        if let Some(result) = child.0.try_wait()? {
            break result;
        }
        if INTERRUPTED.load(Ordering::Relaxed) {
            bail!("QEMU interrupted");
        }
        if matches!(action, Action::Test) {
            if start.elapsed() > Duration::from_secs(60) {
                bail!("boot timed out, see {}", log.display());
            }
            // Firmware failures may halt inside the loader indefinitely.
            let data = fs::read(&log)?;
            if String::from_utf8_lossy(&data).contains("Glenda UEFI failed") {
                bail!("loader rejected the boot payload, see {}", log.display());
            }
        }
        thread::sleep(Duration::from_millis(50));
    };
    ensure!(status.success(), "QEMU exited with {status}");
    if matches!(action, Action::Test) {
        let data = fs::read(&log)?;
        let output = String::from_utf8_lossy(&data);
        ensure!(
            !output.contains("GLENDA:FAIL"),
            "guest failure: {}",
            log.display()
        );
        if isa == Isa::Loongarch64 {
            let records = output
                .lines()
                .filter(|s| s.starts_with("Glenda UEFI"))
                .collect::<Vec<_>>();
            ensure!(
                records
                    == [
                        "Glenda UEFI: loading boot.index",
                        "Glenda UEFI: loaded ELF64",
                        "Glenda UEFI: verified boot payloads",
                        "Glenda UEFI: exiting boot services",
                        "Glenda UEFI: entering kernel"
                    ],
                "unexpected LoongArch64 loader records, see {}",
                log.display()
            );
        }
        let mut required = vec![
            "GLENDA:ENTRY",
            "GLENDA:BOOTINFO",
            "GLENDA:ROOT",
            "GLENDA:PREEMPT",
            "GLENDA:STARTINFO",
            "GLENDA:INVOKE",
            "GLENDA:CSPACE",
            "GLENDA:RAM",
            "GLENDA:IPC",
            "GLENDA:CARRIER_CHECK",
            "GLENDA:GO_RUNTIME_CHECK",
            "GLENDA:APPROVED",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        for name in plan.config.modules.keys() {
            required.push(format!("GLENDA:MODULE {name}"));
            if name == "virtio-blk"
                && let Some(hash) = &first_block
            {
                required.push(format!("GLENDA:BLOCK_READ {hash}"));
            }
            required.push(format!("GLENDA:UNLOAD {name}"));
        }
        let cpus = cfg.and_then(|c| c.cpus).unwrap_or(if x86 { 1 } else { 4 });
        let count = cpus - 1;
        let remote = format!("GLENDA:CALL_REMOTE peers={count} immediate={count} deferred={count}");
        let records = output
            .lines()
            .filter(|s| s.starts_with("GLENDA:CALL_REMOTE"))
            .collect::<Vec<_>>();
        ensure!(
            records.len() == usize::from(cpus > 1)
                && records.iter().all(|s| s.trim_end() == remote),
            "incorrect remote Call records, see {}",
            log.display()
        );
        if cpus > 1 {
            required.push(remote);
            required.push("GLENDA:SMP".into());
        }
        required.extend([
            "GLENDA:TIMER".into(),
            "GLENDA:ISOLATION".into(),
            "GLENDA:USER_CALL immediate=66 pending=66 timer=1 ordinary=AGAIN".into(),
            "GLENDA:USER_SHORT tag=9 immediate=30 pending=30 cookie=41 timer=1".into(),
            "GLENDA:USER_REPLY".into(),
            "GLENDA:USER_CANCEL".into(),
            "GLENDA:USER".into(),
            "GLENDA:PASS".into(),
        ]);
        let mut lines = output.lines();
        for marker in &required {
            ensure!(
                lines.any(|line| line.trim_end() == marker),
                "missing {marker}, see {}",
                log.display()
            );
        }
        ensure!(
            output
                .lines()
                .any(|line| line.trim_end().ends_with(&format!(" cpus={cpus}"))),
            "CPU count mismatch"
        );
        crate::atomic(
            &reports.join("boot.json"),
            &serde_json::to_vec_pretty(&serde_json::json!({
                "isa":isa,"cpus":cpus,"markers":required,"serial_sha256":crate::digest(&data),
                "attached_alpine_base":root_hash,"verified_block_sha256":first_block,
                "esp_sha256":crate::digest(&fs::read(&media.disk)?),"result":"boot-passed"
            }))?,
        )?;
        println!("{} boot passed, serial log {}", isa.name(), log.display());
    }
    Ok(())
}

pub fn handle_interrupts() -> Result<()> {
    ctrlc::set_handler(|| INTERRUPTED.store(true, Ordering::Relaxed))?;
    Ok(())
}
