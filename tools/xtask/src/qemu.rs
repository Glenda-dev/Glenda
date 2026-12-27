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
    os::unix::{fs::PermissionsExt, net::UnixStream},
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

#[derive(Clone, Copy, Debug)]
pub struct Forward {
    host: u16,
    guest: u16,
}

impl std::str::FromStr for Forward {
    type Err = &'static str;
    fn from_str(arg: &str) -> Result<Self, Self::Err> {
        fn port(s: &str) -> Result<u16, &'static str> {
            if s.bytes().all(|b| b.is_ascii_digit())
                && let Ok(n @ 1..) = s.parse::<u16>()
            {
                return Ok(n);
            }
            Err("expected a TCP port in 1..65535")
        }
        let (host, guest) = arg.split_once(':').ok_or("expected HOST:GUEST")?;
        Ok(Self { host: port(host)?, guest: port(guest)? })
    }
}

pub fn network_options(ports: &[Forward], debug: Option<u16>) -> Result<String> {
    use std::fmt::Write;
    let mut used = std::collections::BTreeSet::from_iter(debug);
    let mut spec = String::from("user,id=net0");
    for &Forward { host, guest } in ports {
        ensure!(used.insert(host), "duplicate loopback port {host}");
        write!(spec, ",hostfwd=tcp:127.0.0.1:{host}-:{guest}")?;
    }
    Ok(spec)
}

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

fn copy_vars(template: &Path, vars: &Path) -> Result<()> {
    // fs::copy preserves the mode of immutable firmware templates. QEMU
    // opens the per-boot variable store read/write, even for a read-only ESP.
    fs::copy(template, vars)?;
    fs::set_permissions(vars, fs::Permissions::from_mode(0o600))?;
    Ok(())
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

pub fn launch(plan: &Plan, media: &Media, action: Action, cli: &crate::Cli) -> Result<()> {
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
    let system = plan.config.modules.contains_key("linux-persona");
    let source = cli
        .disk
        .as_deref()
        .map(|p| crate::disk::resolve(p, isa, system))
        .transpose()?;
    let mut memory_mib = cfg.and_then(|c| c.memory_mib).unwrap_or(2048);
    if system {
        let volume = source.as_ref().context("this product requires --disk")?;
        memory_mib = memory_mib.max(volume.memory_mib()?);
    }
    let x86 = isa == Isa::X86_64;
    let explicit = env::var_os("GLENDA_X86_HOST");
    let local = explicit
        .as_ref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| plan.root.join("target/x86-host/usr"));
    let installed = env::var_os("PATH")
        .is_some_and(|v| env::split_paths(&v).any(|d| d.join("qemu-system-x86_64").is_file()));
    let bundled =
        x86 && (explicit.is_some() || !installed) && local.join("bin/qemu-system-x86_64").is_file();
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
    let (firmware, template) = if isa == Isa::Loongarch64 && env::var_os("GLENDA_EDK2").is_none() {
        [
            edk.join("loongarch64"),
            "/usr/share/qemu-efi-loongarch64".into(),
            plan.root.join("target/host/firmware/loongarch64"),
        ]
        .into_iter()
        .map(|dir| (dir.join("QEMU_EFI.fd"), dir.join("QEMU_VARS.fd")))
        .find(|(code, vars)| code.is_file() && vars.is_file())
        .context("missing LoongArch64 UEFI firmware, run tools/prepare-loongarch64-uefi.sh")?
    } else {
        (
            ovmf("GLENDA_OVMF_CODE", platform.firmware),
            ovmf("GLENDA_OVMF_VARS", platform.vars),
        )
    };
    ensure!(
        template.is_file() && firmware.is_file(),
        "{} requires {} and {}",
        isa.name(),
        firmware.display(),
        template.display()
    );
    let temp = tempfile::tempdir_in(&reports)?;
    let vars = temp.path().join("vars.fd");
    copy_vars(&template, &vars)?;
    let mut cmd = if bundled {
        let mut cmd = Command::new(local.join("bin/qemu-system-x86_64"));
        cmd.arg("-L").arg(local.join("share/qemu"));
        cmd
    } else {
        Command::new(format!("qemu-system-{}", isa.name()))
    };
    if let Some(icount) = env::var_os("GLENDA_VM_ICOUNT") {
        use crate::rootfs::Boot;
        ensure!(
            icount == "1" && isa == Isa::Aarch64
                && matches!(cli.boot(), Some(Boot::Vm1 | Boot::XnuVm | Boot::XnuHosted)),
            "instruction clock requires an AArch64 VM or KHI functional test"
        );
        cmd.args(["-accel", "tcg,thread=single", "-icount", "shift=1,align=off,sleep=off"]);
        eprintln!("VM functional clock=icount shift=1 tcg=single");
    }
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
        Isa::Aarch64 if cli.boot().is_some_and(|b| b.personality().needs_vhe()) => (
            "virt,acpi=off,gic-version=3,secure=off,virtualization=on",
            "neoverse-n1",
        ),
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
    ]);
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() && !matches!(action, Action::Test) {
        cmd.args([
            "-chardev",
            "stdio,id=glenda-console,signal=off",
            "-serial",
            "chardev:glenda-console",
        ]);
    } else {
        cmd.args(["-serial", "stdio"]);
    }
    let line = cli.boot_args()?;
    if !line.is_empty() {
        cmd.arg("-fw_cfg").arg(format!(
            "name={},string={}",
            glenda_boot_options::KEY,
            line.replace(',', ",,")
        ));
    }
    cmd.arg("-smp")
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
        .arg(memory_mib.to_string());
    block(&mut cmd, "code", &firmware, true);
    block(&mut cmd, "vars", &vars, false);
    block(&mut cmd, "esp", &media.disk, true);
    cmd.args([
        "-device",
        "virtio-blk-pci,drive=esp,disable-legacy=on,bootindex=1",
    ]);
    if cli.boot()==Some(crate::rootfs::Boot::Native) && matches!(isa,Isa::Riscv64|Isa::Aarch64) {
        cmd.args(["-global","virtio-mmio.force-legacy=false"]);
    }
    if system || cli.boot()==Some(crate::rootfs::Boot::Native) {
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
        let network = network_options(cli.forwards(), None)?;
        cmd.args([
            "-netdev",
            &network,
            "-device",
            if x86 || isa == Isa::Loongarch64 {
                "virtio-net-pci,addr=0x5,disable-legacy=on,romfile=,netdev=net0,mac=52:54:00:12:34:56"
            } else {
                "virtio-net-device,bus=virtio-mmio-bus.1,netdev=net0,mac=52:54:00:12:34:56"
            },
        ]);
    }
    let (root_hash, first_block) = if let Some(source) = source {
        let (disk, hash, first) = source.copy(temp.path())?;
        // Only disposable, provisioned login fixtures get a session
        // password. Never rewrite an arbitrary user-provided root.
        let selected = glenda_boot_options::Options::parse(line.as_bytes())
            .map_err(anyhow::Error::msg)?
            .init;
        if system
            && (source.prepared_for(&plan.root.join("target/alpine"), isa)
                || source.distribution.as_deref() == Some("Debian"))
            && selected.is_none_or(|init| init == "/sbin/init")
            && matches!(action, Action::Run)
        {
            let mut prepare = Command::new("python3");
            prepare
                .arg("-B")
                .arg(plan.root.join("tools/alpine/prepare_launch.py"))
                .arg(&disk);
            if source.distribution.as_deref() == Some("Debian") {
                prepare.arg("--debian");
            }
            crate::exec(&mut prepare)?;
        }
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
            "Attached temporary {} root disk, base SHA-256 {hash}",
            isa.name()
        );
        (Some(hash), Some(first))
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
        if isa == Isa::Loongarch64 {
            let peers = output
                .lines()
                .filter(|s| s.starts_with("GLENDA:AP "))
                .collect::<Vec<_>>();
            ensure!(
                peers.len() == count as usize,
                "incorrect LoongArch peer count"
            );
            for (i, row) in peers.iter().enumerate() {
                let id = i + 1;
                ensure!(
                    row.starts_with(&format!("GLENDA:AP index={id} cpuid={id} root=0x"))
                        && row.trim_end().ends_with(" stack=private timer=irq"),
                    "missing LoongArch secondary timer or identity"
                );
            }
            if count != 0 {
                required.push(format!("GLENDA:AP_RETIRED peers={count}"));
            }
        }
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
                "attached_disk_sha256":root_hash,"verified_block_sha256":first_block,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immutable_template_gives_each_boot_private_writable_vars() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let template = dir.path().join("QEMU_VARS.fd");
        let vars = dir.path().join("vars.fd");
        fs::write(&template, b"factory")?;
        fs::set_permissions(&template, fs::Permissions::from_mode(0o444))?;
        copy_vars(&template, &vars)?;
        assert_eq!(fs::metadata(&vars)?.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&vars)?, b"factory");
        fs::write(&vars, b"boot")?;
        assert_eq!(fs::metadata(&template)?.permissions().mode() & 0o777, 0o444);
        assert_eq!(fs::read(template)?, b"factory");
        Ok(())
    }
}
