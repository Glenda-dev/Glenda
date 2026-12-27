//! Shared native glenda / cargo xtask entry.
#![forbid(unsafe_code)]
mod approval;
mod archive;
mod build;
mod chain;
mod config;
mod disk;
mod loong_pe;
mod media;
mod pack;
mod qemu;
mod rootfs;

use anyhow::{Context, Result, ensure};
use clap::{Args, CommandFactory, Parser, Subcommand};
use config::{Isa, Mode, Plan};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

#[derive(Debug)]
struct Stage(u8);
impl std::fmt::Display for Stage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "stage {}", self.0)
    }
}
fn stage<T>(code: u8, res: Result<T>) -> Result<T> {
    if res.as_ref().is_err_and(|e| e.is::<Stage>()) {
        res
    } else {
        res.context(Stage(code))
    }
}
fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn exec(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().with_context(|| format!("launch {cmd:?}"))?;
    ensure!(status.success(), "{cmd:?} exited with {status}");
    Ok(())
}
fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("no output directory")?;
    fs::create_dir_all(parent)?;
    if fs::read(path).is_ok_and(|existing| existing == bytes) {
        return Ok(());
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.persist(path)?;
    Ok(())
}

#[derive(Parser)]
#[command(name = "glenda", version, about = "Build and verify Glenda systems")]
struct Cli {
    #[arg(long, global = true)]
    manifest_path: Option<PathBuf>,
    #[arg(long, global = true)]
    config: Option<String>,
    #[arg(long, global = true)]
    offline: bool,
    /// Use a private copy of an ext4 file, an ISA directory, or their common parent.
    #[arg(long, global = true, value_name = "FILE_OR_DIR")]
    disk: Option<PathBuf>,
    /// Kernel options for run or debug (e.g. --cmdline 'console=ttyS0 init=/bin/sh').
    #[arg(long, global = true, allow_hyphen_values = true)]
    cmdline: Option<String>,
    /// Include verbose kernel initialization and device logs.
    #[arg(long, short = 'v', global = true)]
    verbose: bool,
    /// Start a diagnostic root shell instead of the distribution's init.
    #[arg(long, global = true, requires = "disk")]
    shell: bool,
    /// With test or media --test, exercise the guest repository even when building offline.
    #[arg(long, global = true, requires = "disk")]
    live: bool,
    #[command(subcommand)]
    command: Action,
}

#[derive(Args)]
struct Selection {
    #[arg(long)]
    package: Option<String>,
    #[arg(long)]
    target: Option<Isa>,
}

#[derive(Args)]
struct Inspection {
    #[command(flatten)]
    selection: Selection,
    /// Write the canonical module declarations and interface snapshots here.
    #[arg(long, value_name = "DIRECTORY")]
    contracts: Option<PathBuf>,
    /// Verify a deployment plan with its explicit module and kernel inputs.
    #[arg(long, value_name = "TOML")]
    assembly: Option<PathBuf>,
}

#[derive(Args)]
struct Network {
    /// Override this launch's preset CPU count (1 through 64).
    #[arg(long, value_parser = parse_cpus)]
    cpus: Option<u32>,
    /// Forward a TCP port on 127.0.0.1 to the guest. Repeat for multiple ports.
    #[arg(long, value_name = "HOST:GUEST")]
    forward: Vec<qemu::Forward>,
}

#[derive(Args)]
struct GoOptions {
    /// Use optimized base kernels with the same signed diagnostic modules.
    #[arg(long)]
    release: bool,
}

fn parse_cpus(value: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .ok()
        .filter(|n| config::LAUNCH_CPUS.contains(n) && value == n.to_string())
        .ok_or_else(|| "expected 1 through 64 virtual CPUs".into())
}

#[derive(Args, Debug, Default)]
struct ImageOptions {
    /// Optimize all selected slices without changing the preset or local configuration.
    #[arg(long)]
    release: bool,
    /// Build a separate single-ISA development product. The default includes all four ISAs.
    #[arg(long)]
    dev_slice: bool,
    /// Place the complete boot image and its sidecars in this directory.
    #[arg(long, value_name = "DIRECTORY")]
    image_dir: Option<PathBuf>,
    /// Boot from this immutable root directory. Native roots contain /init.
    #[arg(long, value_name="DIRECTORY_OR_CPIO", conflicts_with="disk")]
    rootfs: Option<PathBuf>,
    /// Sign a separate QEMU PCI assignment for the selected Linux Persona product.
    #[arg(long, value_name="DIRECTORY", conflicts_with="rootfs")]
    persona_fabric: Option<PathBuf>,
    /// Select the startup service for the supplied root.
    #[arg(long, value_enum, requires="rootfs")]
    boot: Option<rootfs::Boot>,
}

#[derive(Subcommand)]
enum Action {
    /// Pack a shared native root with all four ISA slices of every executable and DSO.
    Rootfs {
        #[arg(value_name="STAGING_DIRECTORY")]
        source: PathBuf,
        #[arg(long,short='o',value_name="ARCHIVE")]
        output: PathBuf,
    },
    /// Validate and install a named configuration.
    Defconfig {
        name: Option<String>,
        #[arg(long)]
        force: bool,
    },
    /// Validate the chosen targets, interfaces and tools.
    Check(Inspection),
    /// Show the resolved inputs and Ninja graph.
    Plan(Inspection),
    /// Compile and check the loader and ELF slices.
    Build(Selection),
    /// Execute host tests and boot the selected system under QEMU.
    Test(Selection),
    /// Assemble a GPT disk with a complete FatELF and EFI system partition.
    Image(ImageOptions),
    /// Boot the product in QEMU.
    Run {
        #[command(flatten)]
        image: ImageOptions,
        #[command(flatten)]
        network: Network,
        /// Open a Dropbear shell on the selected disk. Use a root with Dropbear installed
        /// or an in-guest package mirror. Offline lab fixtures use target/selfhost-apk.
        #[arg(long, requires = "disk", conflicts_with_all=["live","shell","forward"])]
        ssh: bool,
    },
    /// Pause at firmware reset and report a loopback GDB endpoint.
    Debug {
        #[command(flatten)]
        image: ImageOptions,
        #[command(flatten)]
        network: Network,
        #[arg(long,value_parser=clap::value_parser!(u16).range(1..))]
        port: Option<u16>,
        /// Debug on a single virtual CPU without changing the preset or image.
        #[arg(long, conflicts_with = "cpus")]
        uniprocessor: bool,
    },
    /// Assemble a shared disk from two to four independently validated presets.
    Media {
        #[arg(num_args=2..=4, required=true)]
        presets: Vec<String>,
        #[arg(long)]
        test: bool,
        /// Test an exported self-host image against a pinned builder report.
        #[arg(long, num_args = 3, value_names = ["IMAGE", "EVIDENCE", "SHA256"],
              requires_all = ["test", "live"])]
        sealed: Vec<PathBuf>,
    },
    /// Build an isolated three-ISA signed Go runtime diagnostic ESP.
    GoDiagnostic(GoOptions),
    /// Build four independently loaded Go leaves for nested call diagnostics.
    GoChainDiagnostic(GoOptions),
    /// Measure unprivileged Short and Call round trips on a separate ESP.
    IpcBench {
        /// Include the LoongArch64 release kernel and UEFI loader.
        #[arg(long)]
        loongarch64: bool,
    },
    /// Package all declared module slices.
    Pack {
        #[arg(long)]
        package: Option<String>,
        #[arg(long)]
        mode: Option<Mode>,
    },
    /// Reserved for distribution of the third-party SDK.
    Sdk,
}

fn install_config(root: &Path, name: &str, force: bool) -> Result<()> {
    let src = config::preset(root, name)?;
    let dest = root.join("config.toml");
    Plan::load(root, src.clone())?;
    let data = fs::read(&src)?;
    if let Ok(existing) = fs::read(&dest) {
        if existing == data {
            return Ok(());
        }
        ensure!(force, "{} differs, use --force to replace", dest.display());
    }
    let mut temp = tempfile::NamedTempFile::new_in(root)?;
    temp.write_all(&data)?;
    if force {
        temp.persist(&dest)?;
    } else {
        temp.persist_noclobber(&dest)?;
    }
    println!("{} -> {}", src.display(), dest.display());
    Ok(())
}

fn inputs(root: &Path, preset: Option<&str>) -> Result<Plan> {
    let source = match preset {
        Some(name) => config::preset(root, name)?,
        None => root.join("config.toml"),
    };
    let plan = Plan::load(root, source)?;
    if root.join("interfaces").is_dir() {
        stage(5, plan.catalog.verify_snapshots(root.join("interfaces")))?;
    }
    Ok(plan)
}

fn prepare_alpine(root: &Path, arches: &[&str], offline: bool) -> Result<()> {
    let mut cmd = Command::new("python3");
    cmd.current_dir(root).arg("tools/alpine/fixtures.py");
    if offline {
        cmd.arg("--offline");
    }
    exec(cmd.args(arches))
}

fn acceptance_commands(root: &Path, media: &media::Media, cli: &Cli) -> Result<Vec<Command>> {
    let selected = cli.disk.as_deref().context("test requires a root volume")?;
    let image = media.disk.parent().context("media directory")?;
    let mut commands = Vec::new();
    let mut alpine = Vec::new();
    // A shared ESP can serve a different distribution for each ISA.
    for &isa in media.symbols.keys() {
        let disk = disk::resolve(selected, isa, true)?;
        if disk.prepared_for(&root.join("target/alpine"), isa) {
            alpine.push(isa.name());
            continue;
        }
        disk.verify(&disk.path)?;
        let check = if disk.distribution.as_deref() == Some("Debian") {
            "tests/debian/check.py"
        } else {
            ensure!(!cli.live, "this root disk has no live repository test");
            "tests/boot/rootfs.py"
        };
        let mut cmd = Command::new("python3");
        cmd.current_dir(root)
            .args(["-B", check, isa.name(), "--disk"])
            .arg(&disk.path)
            .arg("--image")
            .arg(image)
            .args(cli.live.then_some("--live"));
        commands.push(cmd);
    }
    if !alpine.is_empty() {
        let mut cmd = Command::new("python3");
        cmd.current_dir(root)
            .arg("tests/alpine/accept.py")
            .arg("--image")
            .arg(image);
        for arch in alpine {
            cmd.args(["--arch", arch]);
        }
        cmd.args(cli.offline.then_some("--offline"))
            .args(cli.live.then_some("--live"));
        commands.push(cmd);
    }
    Ok(commands)
}

fn acceptance(root: &Path, media: &media::Media, cli: &Cli) -> Result<()> {
    for mut command in acceptance_commands(root, media, cli)? {
        exec(&mut command)?;
    }
    Ok(())
}

fn tests(
    plan: &Plan,
    offline: bool,
    revision: Option<&str>,
    fixtures: &[&str],
    targets: &str,
) -> Result<()> {
    let root = &plan.root;
    let alpine = !fixtures.is_empty();
    if plan.config.modules.contains_key("linux-persona") && alpine {
        prepare_alpine(root, fixtures, offline)?;
    }
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root).args(["test", "--workspace"]);
    if offline {
        cmd.arg("--offline");
    }
    exec(&mut cmd)?;
    if let Some(rev) = revision {
        exec(
            Command::new(root.join("tools/llgo/test.sh"))
                .current_dir(root)
                .arg(if offline { "--offline" } else { "--online" })
                .env("GLENDA_LLGO_REV", rev)
                .env("GLENDA_TEST_ARCHES", targets),
        )?;
    }
    if plan.config.modules.contains_key("virtio-blk") {
        let dir = root.join("target/cpp/host");
        exec(
            Command::new("cmake")
                .arg("-S")
                .arg(root)
                .arg("-B")
                .arg(&dir)
                .args(["-G", "Ninja"]),
        )?;
        exec(Command::new("cmake").arg("--build").arg(&dir))?;
        exec(
            Command::new("ctest")
                .arg("--test-dir")
                .arg(&dir)
                .arg("--output-on-failure"),
        )?;
        exec(
            Command::new("python3")
                .current_dir(root)
                .arg("tests/virtio/device/run.py")
                .env("GLENDA_TEST_ARCHES", targets),
        )?;
    }
    if plan.config.product.kind == config::Kind::System {
        let mut go = Command::new("go");
        go.current_dir(root)
            .env("GLENDA_TEST_ARCHES", targets)
            .env("GOWORK", "off")
            .env("CGO_ENABLED", "0")
            .args([
                "test",
                "-mod=readonly",
                "-count=1",
                "./services/...",
                "./tests/...",
            ]);
        if offline {
            go.env("GOPROXY", "off")
                .env("GOSUMDB", "off")
                .env("GOTOOLCHAIN", "local");
        }
        if alpine {
            go.env("GLENDA_REQUIRE_ALPINE", "1")
                .env("GLENDA_TEST_ARCHES", fixtures.join(" "));
        }
        exec(&mut go)?;
        exec(
            Command::new("sh")
                .arg("tests/verification/run.sh")
                .current_dir(root),
        )?;
    }
    if alpine {
        exec(
            Command::new("python3")
                .arg("tests/alpine/test_host.py")
                .env("GLENDA_TEST_ARCHES", fixtures.join(" "))
                .current_dir(root),
        )?;
    }
    Ok(())
}

fn install_host_tool(root: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let source = std::env::current_exe()?;
    let dir = root.join("target/host").join(env!("GLENDA_BUILD_HOST"));
    let path = dir.join("glenda");
    if source == path {
        return Ok(());
    }
    fs::create_dir_all(&dir)?;
    let file = tempfile::NamedTempFile::new_in(dir)?;
    fs::copy(source, file.path())?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    file.persist(path)?;
    Ok(())
}

fn validate_media(a: &Plan, b: &Plan) -> Result<()> {
    ensure!(a.isa() != b.isa(), "duplicate media architecture");
    ensure!(
        a.config.product.kind == config::Kind::System
            && b.config.product.kind == config::Kind::System,
        "media requires system products"
    );
    ensure!(
        a.profile() == b.profile()
            && a.native_bench == b.native_bench
            && a.config.modules == b.config.modules
            && a.config.bindings == b.config.bindings,
        "inconsistent multi-ISA products"
    );
    Ok(())
}

fn require_block_driver(plan: &Plan) -> Result<()> {
    ensure!(
        plan.config.product.kind == config::Kind::System
            && plan.config.modules.get("virtio-blk") == Some(&Mode::Kernel),
        "--disk requires a system with a kernel virtio-blk driver"
    );
    Ok(())
}

fn check_ssh(plan: &Plan, accel: Option<&std::ffi::OsStr>) -> Result<()> {
    ensure!(
        matches!(
            plan.isa(),
            Isa::X86_64 | Isa::Aarch64 | Isa::Riscv64 | Isa::Loongarch64
        ) && ["linux-persona", "virtio-net", "network", "unix-socket"]
            .iter()
            .all(|name| plan.config.modules.get(*name) == Some(&Mode::Kernel)),
        "--ssh requires a Linux system with networking (x86_64, aarch64, riscv64 or loongarch64)"
    );
    ensure!(
        plan.isa() != Isa::X86_64 || accel.is_none_or(|value| value == "tcg" || value == "kvm"),
        "GLENDA_X86_ACCEL must be tcg or kvm on x86_64"
    );
    Ok(())
}

fn ssh_command(plan: &Plan, media: &media::Media, offline: bool) -> Result<Command> {
    let mut cmd = Command::new("python3");
    cmd.current_dir(&plan.root)
        .arg("tools/selfhost/ssh.py")
        .arg(plan.isa().name())
        .args(["--shell", "--image"])
        .arg(media.disk.parent().context("media directory")?);
    if offline {
        cmd.arg("--mirror")
            .arg(plan.root.join("target/selfhost-apk"));
    }
    Ok(cmd)
}

fn launch_ssh(plan: &Plan, media: &media::Media, cli: &Cli, disk: &disk::Disk) -> Result<Command> {
    if disk.prepared_for(&plan.root.join("target/alpine"), plan.isa()) {
        let mut cmd = ssh_command(plan, media, cli.offline)?;
        cmd.arg("--cpus").arg(cli.cpus(plan).to_string());
        cmd.arg(format!("--cmdline={}", cli.boot_args()?));
        return Ok(cmd);
    }
    // The generic runner uses installed Dropbear or a mirror inside the
    // volume. It selects its own shell once, including on an offline run.
    let mut cmd = Command::new("python3");
    cmd.current_dir(&plan.root)
        .args([
            "-B",
            "tools/selfhost/run.py",
            plan.isa().name(),
            "--ssh",
            "--disk",
        ])
        .arg(&disk.path)
        .arg("--image")
        .arg(media.disk.parent().context("media directory")?)
        .arg(format!(
            "--cmdline={}",
            cli.cmdline.as_deref().unwrap_or_default()
        ));
    if cli.verbose {
        cmd.arg("-v");
    }
    cmd.arg("--memory-mib").arg(disk.memory_mib()?.to_string());
    cmd.arg("--cpus").arg(cli.cpus(plan).to_string());
    Ok(cmd)
}

impl Cli {
    fn cpus(&self, plan: &Plan) -> u32 {
        let requested = match &self.command {
            Action::Debug { uniprocessor: true, .. } => Some(1),
            Action::Run { network, .. } | Action::Debug { network, .. } => network.cpus,
            _ => None,
        };
        requested
            .or_else(|| plan.config.qemu.as_ref().and_then(|cfg| cfg.cpus))
            .unwrap_or(4)
    }

    fn forwards(&self) -> &[qemu::Forward] {
        match &self.command {
            Action::Run { network, .. } | Action::Debug { network, .. } => &network.forward,
            _ => &[],
        }
    }

    fn image(&self) -> Option<&ImageOptions> {
        match &self.command {
            Action::Image(opts) | Action::Run {image:opts,..} | Action::Debug {image:opts,..} => Some(opts),
            _ => None,
        }
    }

    fn boot(&self) -> Option<rootfs::Boot> {
        self.image().and_then(|i| i.rootfs.as_ref().map(|_| i.boot.unwrap_or_default()))
    }


    // clap keeps the last value of a global argument supplied on both sides
    // of a subcommand. Never silently switch to a second root volume.
    fn parse_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Self, clap::Error> {
        let mut disks = 0;
        let mut options = true;
        let mut cmdline = false;
        let mut missing_value = false;
        let cli = Self::try_parse_from(args.into_iter().inspect(|item| {
            let arg = item.as_encoded_bytes();
            if options {
                missing_value |= cmdline && arg.starts_with(b"--");
                cmdline = arg == b"--cmdline";
                options = arg != b"--";
                if arg == b"--disk" || arg.starts_with(b"--disk=") {
                    disks += 1;
                }
            }
        }))?;
        if missing_value {
            return Err(Self::command().error(
                clap::error::ErrorKind::InvalidValue,
                "missing --cmdline value (use --cmdline=VALUE for options starting with '--')",
            ));
        }
        if disks > 1 {
            return Err(Self::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "--disk may only be specified once",
            ));
        }
        Ok(cli)
    }

    fn alpine_fixture(&self, root: &Path, isa: Isa) -> bool {
        let prepared = root.join("target/alpine");
        self.disk.as_deref().is_some_and(|p| {
            if let Ok(volume) = disk::resolve(p, isa, true) {
                return volume.prepared_for(&prepared, isa);
            }
            // Only provision missing lab inputs. Existing malformed sidecars
            // must reach check_disk instead of being mistaken for a fresh setup.
            if prepared.join(isa.name()).join("system.ext4").exists() {
                return false;
            }
            p == prepared
                || (p == Path::new("target/alpine")
                    && std::env::current_dir().is_ok_and(|cwd| cwd == root))
                || p.canonicalize()
                    .is_ok_and(|path| prepared.canonicalize().is_ok_and(|known| path == known))
        })
    }
    fn check_disk(&self, plan: &Plan) -> Result<()> {
        let resident = plan.config.modules.contains_key("linux-persona")
            && plan.config.product.kind == config::Kind::System;
        let launch = matches!(self.command, Action::Run { .. } | Action::Debug { .. });
        let test = matches!(
            self.command,
            Action::Test(_) | Action::Media { test: true, .. }
        );
        ensure!(!self.live || resident, "--live needs a Linux system");
        ensure!(!self.shell || resident, "--shell needs a Linux system");
        ensure!(
            !(resident && (launch || test)) || self.disk.is_some(),
            "a Linux system needs --disk FILE_OR_DIR"
        );
        let Some(selected) = &self.disk else {
            return Ok(());
        };
        require_block_driver(plan)?;
        // The provisioned lab directory may be created during host tests.
        if test && self.alpine_fixture(&plan.root, plan.isa()) {
            return Ok(());
        }
        let volume = disk::resolve(selected, plan.isa(), resident)?;
        volume.check_header()?;
        if resident {
            volume.memory_mib()?;
        }
        ensure!(
            !self.live || volume.distribution.as_deref() == Some("Debian"),
            "this root disk has no live repository test"
        );
        Ok(())
    }
    fn boot_args(&self) -> Result<String> {
        let mut args = self.cmdline.clone().unwrap_or_default();
        let ssh = matches!(self.command, Action::Run { ssh: true, .. });
        for extra in [
            self.verbose.then_some("-v"),
            (self.shell || ssh).then_some("init=/bin/sh"),
        ]
        .into_iter()
        .flatten()
        {
            if !args.is_empty() {
                args.push(' ')
            }
            args.push_str(extra);
        }
        glenda_boot_options::Options::parse(args.as_bytes()).map_err(anyhow::Error::msg)?;
        Ok(args)
    }
}

fn run(cli: Cli) -> Result<()> {
    let root = stage(2, config::locate(cli.manifest_path.as_deref()))?;
    if !matches!(
        cli.command,
        Action::Defconfig { .. } | Action::Plan(_) | Action::Check(_) | Action::Sdk
    ) {
        install_host_tool(&root)?;
    }
    if (cli.shell || cli.verbose || cli.cmdline.is_some())
        && !matches!(cli.command, Action::Run { .. } | Action::Debug { .. })
    {
        return Err(anyhow::anyhow!("kernel options require run or debug").context(Stage(2)));
    }
    stage(2, cli.boot_args())?;
    if cli.live
        && !matches!(
            cli.command,
            Action::Test(_) | Action::Media { test: true, .. }
        )
    {
        return Err(anyhow::anyhow!("--live requires a Linux test").context(Stage(2)));
    }
    if cli.disk.is_some()
        && !matches!(
            cli.command,
            Action::Test(_)
                | Action::Run { .. }
                | Action::Debug { .. }
                | Action::Media { test: true, .. }
        )
    {
        return Err(anyhow::anyhow!("--disk needs a QEMU launch").context(Stage(2)));
    }
    if let Action::Rootfs{source,output}=&cli.command {
        ensure!(cli.config.is_none(),"a shared rootfs has no running preset");
        let bytes=stage(5,rootfs::native(source))?;
        atomic(output,&bytes)?;
        println!("shared native rootfs: 4 ISAs, {} bytes, SHA-256 {}\n{}",bytes.len(),digest(&bytes),output.display());
        return Ok(());
    }
    if let Action::Defconfig { name, force } = &cli.command {
        stage(2, check_defconfig(&cli))?;
        return stage(
            2,
            install_config(&root, name.as_deref().unwrap_or("default"), *force),
        );
    }
    if let Action::IpcBench { loongarch64 } = cli.command {
        ensure!(cli.config.is_none(), "ipc-bench uses release presets");
        let mut plans = ["riscv64", "aarch64", "x86_64"]
            .into_iter()
            .chain(loongarch64.then_some("loongarch64"))
            .map(|arch| inputs(&root, Some(&format!("{arch}-uefi-release"))))
            .collect::<Result<Vec<_>>>()?;
        let rev = stage(3, build::resolve_llgo(&root, cli.offline, false))?;
        let mut binaries = Vec::new();
        for plan in &mut plans {
            ensure!(
                plan.config.bindings.is_empty()
                    && !plan.config.modules.contains_key("linux-persona"),
                "ipc-bench needs unbound native products"
            );
            plan.config.product.name = format!("glenda-{}-ipc-bench", plan.isa().name());
            plan.native_bench = true;
            stage(3, build::check(plan))?;
            let artifacts = stage(4, build::compile(plan, cli.offline, Some(&rev)))?;
            binaries.push((&*plan, artifacts));
        }
        stage(5, media::assemble(binaries))?;
        return Ok(());
    }
    if let Action::GoDiagnostic(opts) | Action::GoChainDiagnostic(opts) = &cli.command {
        ensure!(
            cli.config.is_none(),
            "Go diagnostics use the UEFI base presets"
        );
        let mut plans = ["riscv64", "aarch64", "x86_64"]
            .map(|arch| inputs(&root, Some(&format!("{arch}-uefi-base"))))
            .into_iter()
            .collect::<Result<Vec<_>>>()?;
        let rev = stage(3, build::resolve_llgo(&root, cli.offline, true))?;
        let mut binaries = Vec::new();
        for plan in &mut plans {
            ensure!(
                plan.config.modules.is_empty(),
                "diagnostic requires empty base"
            );
            if opts.release {
                plan.config.product.profile = config::Profile::Release;
            }
            stage(3, build::check(plan))?;
            let mut artifacts = stage(4, build::compile(plan, cli.offline, None))?;
            if matches!(cli.command, Action::GoChainDiagnostic(_)) {
                for (role, name) in glenda_module::GO_CHAIN.into_iter().enumerate() {
                    let elf = stage(4, chain::build(&root, &rev, plan.isa().name(), role))?;
                    plan.config.modules.insert(name.to_owned(), Mode::Kernel);
                    artifacts.modules.insert(name.to_owned(), elf);
                }
                binaries.push((&*plan, artifacts));
                continue;
            }
            let out = root.join("target/go-diagnostic").join(plan.isa().name());
            stage(
                4,
                exec(
                    Command::new(root.join("tools/llgo/diagnostic.sh"))
                        .current_dir(&root)
                        .env("GLENDA_LLGO_REV", &rev)
                        .arg(plan.isa().name())
                        .arg(&out),
                ),
            )?;
            let name = glenda_module::GO_DIAGNOSTIC.to_owned();
            plan.config.modules.insert(name.clone(), Mode::Kernel);
            artifacts
                .modules
                .insert(name, fs::read(out.join("module.elf"))?);
            binaries.push((&*plan, artifacts));
        }
        stage(5, media::assemble(binaries))?;
        return Ok(());
    }
    if let Action::Media {
        presets,
        test,
        sealed,
    } = &cli.command
    {
        if cli.config.is_some() {
            return Err(anyhow::anyhow!("media takes named presets").context(Stage(2)));
        }
        let plans = presets
            .iter()
            .map(|name| stage(2, inputs(&root, Some(name))))
            .collect::<Result<Vec<_>>>()?;
        let a = &plans[0];
        for (i, plan) in plans.iter().enumerate() {
            for other in &plans[..i] {
                stage(2, validate_media(plan, other))?;
            }
        }
        let resident = a.config.modules.contains_key("linux-persona");
        for plan in &plans {
            stage(2, cli.check_disk(plan))?;
            stage(3, build::check(plan))?;
        }
        let rev = stage(3, build::resolve(a, cli.offline))?;
        if *test {
            let arches = plans
                .iter()
                .map(|p| p.isa().name())
                .collect::<Vec<_>>()
                .join(" ");
            stage(
                6,
                tests(
                    a,
                    cli.offline,
                    rev.as_deref(),
                    &plans
                        .iter()
                        .filter(|p| cli.alpine_fixture(&root, p.isa()))
                        .map(|p| p.isa().name())
                        .collect::<Vec<_>>(),
                    &arches,
                ),
            )?;
        }
        if !sealed.is_empty() {
            ensure!(
                plans.iter().all(|p| cli.alpine_fixture(&root, p.isa())),
                "the exported builder evidence must match the staged acceptance disks"
            );
            // Keep the host tests and fixture preparation above. The guest
            // already assembled and signed this product on its own work disk.
            let mut cmd = Command::new("python3");
            cmd.current_dir(&root)
                .args(["-B", "tests/alpine/sealed.py", "main", "--sealed"])
                .args(sealed);
            for plan in &plans {
                cmd.arg("--arch").arg(plan.isa().name());
            }
            if cli.offline {
                cmd.arg("--offline");
            }
            return stage(6, exec(&mut cmd));
        }
        let mut binaries = Vec::new();
        for plan in &plans {
            binaries.push((
                plan,
                stage(4, build::compile(plan, cli.offline, rev.as_deref()))?,
            ));
        }
        let media = stage(5, media::assemble(binaries))?;
        if *test && resident {
            return stage(6, acceptance(&root, &media, &cli));
        }
        if *test {
            qemu::handle_interrupts()?;
            let mut failures = Vec::new();
            for p in &plans {
                if let Err(err) = qemu::launch(p, &media, qemu::Action::Test, &cli) {
                    failures.push(format!("{}: {err:#}", p.isa().name()));
                }
            }
            if !failures.is_empty() {
                return Err(anyhow::anyhow!(failures.join("\n")).context(Stage(6)));
            }
        }
        return Ok(());
    }
    if matches!(cli.command, Action::Sdk) {
        return Err(anyhow::anyhow!("third-party SDK is not available").context(Stage(3)));
    }
    let mut plan = stage(2, inputs(&root, cli.config.as_deref()))?;
    if cli.image().is_some_and(|opts|opts.release) {
        plan.config.product.profile=config::Profile::Release;
    }
    match &cli.command {
        Action::Check(Inspection { selection: s, .. })
        | Action::Plan(Inspection { selection: s, .. })
        | Action::Build(s) | Action::Test(s) => {
            if s.target.is_some_and(|i| i != plan.isa())
                || s.package
                    .as_ref()
                    .is_some_and(|p| !plan.config.modules.contains_key(p))
            {
                return Err(anyhow::anyhow!(
                    "selection is outside product {}",
                    plan.config.product.name
                )
                .context(Stage(2)));
            }
            if let Some(name) = &s.package {
                stage(2, plan.select(name))?;
            }
        }
        Action::Pack { package, mode } => {
            if let Some(name) = package {
                stage(2, plan.select(name))?;
            }
            if mode.is_some_and(|m| plan.native.values().any(|n| !n.modes.contains(&m)))
                || plan.native.is_empty()
            {
                return Err(anyhow::anyhow!("no matching package or mode").context(Stage(2)));
            }
            stage(3, build::check(&plan))?;
            return stage(5, pack::publish(plan, *mode, cli.offline));
        }
        _ => (),
    }
    stage(2, cli.check_disk(&plan))?;
    if matches!(cli.command, Action::Run { ssh: true, .. }) {
        stage(
            2,
            check_ssh(&plan, std::env::var_os("GLENDA_X86_ACCEL").as_deref()),
        )?;
    }
    let resident = plan.config.modules.contains_key("linux-persona")
        && plan.config.product.kind == config::Kind::System;
    stage(3, build::check(&plan))?;
    if let Action::Check(options) | Action::Plan(options) = &cli.command {
        stage(5, plan.check_contracts(options.contracts.as_deref(), options.assembly.as_deref()))?;
    }
    println!(
        "{} / {} / {} from {}",
        plan.config.product.name,
        plan.profile(),
        plan.isa().name(),
        plan.source.display()
    );
    match &cli.command {
        Action::Check(_) => return Ok(()),
        Action::Plan(_) => {
            println!(
                "modules {}\nconnections {}\n{}",
                serde_json::to_string_pretty(&plan.config.modules)?,
                serde_json::to_string_pretty(&plan.connections)?,
                build::graph(&plan, cli.offline)?
            );
            return Ok(());
        }
        _ => (),
    }
    let mut other = Vec::new();
    let mut startup=None;
    if let Some(opts) = cli.image() {
        stage(2, rootfs::validate(&plan, opts))?;
        if !opts.dev_slice {
            for isa in Isa::ALL.into_iter().filter(|&isa| isa != plan.isa()) {
                let mut slice = stage(2,Plan::load_slice(&root,plan.source.clone(),Some(isa)))?;
                slice.config.product.profile=plan.config.product.profile.clone();
                stage(3,build::check(&slice))?;
                other.push(slice);
            }
        }
    }
    if let Some(opts)=cli.image() {
        startup=stage(2,rootfs::prepare(opts))?;
        if let Some(root)=&startup {
            let providers=stage(2,root.providers())?;
            for item in std::iter::once(&mut plan).chain(&mut other) {
                stage(2,item.native_providers(providers))?;
                stage(3,build::check(item))?;
            }
        }
    }
    if !cli.forwards().is_empty() {
        let debug = match cli.command { Action::Debug { port, .. } => port, _ => None };
        stage(2, qemu::network_options(cli.forwards(), debug))?;
        if !plan.config.modules.contains_key("virtio-net") {
            return Err(anyhow::anyhow!("--forward needs a virtio-net provider").context(Stage(2)));
        }
    }
    let rev = if cli.boot().is_some() && plan.config.modules.is_empty() {
        Some(stage(3, build::resolve_llgo(&root,cli.offline,false))?)
    } else {
        stage(3, build::resolve(&plan, cli.offline))?
    };
    if matches!(cli.command, Action::Test(_)) {
        stage(
            6,
            tests(
                &plan,
                cli.offline,
                rev.as_deref(),
                cli.alpine_fixture(&root, plan.isa())
                    .then_some(plan.isa().name())
                    .as_slice(),
                plan.isa().name(),
            ),
        )?;
    }
    let binaries = stage(4, build::compile(&plan, cli.offline, rev.as_deref()))?;
    if matches!(cli.command, Action::Build(_))
        || (matches!(cli.command, Action::Test(_)) && binaries.system.is_none())
    {
        return Ok(());
    }
    let media = if let Some(opts) = cli.image() {
        let mut builds = vec![(&plan, binaries)];
        for slice in &other {
            builds.push((slice,stage(4,build::compile(slice,cli.offline,rev.as_deref()))?));
        }
        if let Some(s)=&mut startup {stage(4,rootfs::compile(&mut builds,s,rev.as_deref()))?;}
        let fabric=stage(5,opts.persona_fabric.as_deref().map(rootfs::persona_fabric).transpose())?;
        stage(5,media::product(builds, opts.dev_slice, startup, fabric, opts.image_dir.as_deref()))?
    } else {
        stage(5, media::assemble(vec![(&plan, binaries)]))?
    };
    if resident && matches!(cli.command, Action::Test(_)) {
        return stage(6, acceptance(&root, &media, &cli));
    }
    let action = match cli.command {
        Action::Image(_) => return Ok(()),
        Action::Test(_) => qemu::Action::Test,
        Action::Debug { port, .. } => qemu::Action::Debug { port },
        Action::Run { ssh: true, .. } => {
            use std::os::unix::process::CommandExt;
            // Replace xtask so the helper owns the terminal, signals and exit status.
            let disk = stage(
                7,
                disk::resolve(
                    cli.disk.as_deref().context("missing disk")?,
                    plan.isa(),
                    true,
                ),
            )?;
            stage(7, disk.verify(&disk.path))?;
            let mut cmd = stage(7, launch_ssh(&plan, &media, &cli, &disk))?;
            return stage(7, Err(cmd.exec()).context("launch root disk SSH helper"));
        }
        Action::Run { ssh: false, .. } => qemu::Action::Run,
        _ => unreachable!(),
    };
    qemu::handle_interrupts()?;
    stage(
        if matches!(action, qemu::Action::Test) {
            6
        } else {
            7
        },
        qemu::launch(&plan, &media, action, &cli),
    )
}
fn check_defconfig(cli: &Cli) -> Result<()> {
    ensure!(
        !cli.offline && cli.config.is_none(),
        "defconfig only accepts a preset, --manifest-path and --force"
    );
    Ok(())
}

fn main() -> ExitCode {
    let cli = Cli::parse_args(std::env::args_os()).unwrap_or_else(|err| err.exit());
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("glenda: {e:#}");
            ExitCode::from(e.downcast_ref::<Stage>().map_or(1, |s| s.0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_are_loopback_only_and_unambiguous() {
        for action in ["run","debug"] {
            let cli = Cli::try_parse_from(["glenda",action,"--forward","18080:80","--forward=18081:80"]).unwrap();
            assert_eq!(qemu::network_options(cli.forwards(),None).unwrap(),
                "user,id=net0,hostfwd=tcp:127.0.0.1:18080-:80,hostfwd=tcp:127.0.0.1:18081-:80");
            assert!(qemu::network_options(cli.forwards(),Some(18080)).is_err());
            let cli = Cli::try_parse_from(["glenda",action,"--forward","80:80","--forward=80:81"]).unwrap();
            assert!(qemu::network_options(cli.forwards(),None).is_err());
            for value in ["0:80","80:0","65536:1","1:65536","80","1:2:3","1:+2","80:80,restrict=off"] {
                assert!(Cli::try_parse_from(["glenda",action,"--forward",value]).is_err());
            }
        }
        assert!(Cli::try_parse_from(["glenda","image","--forward","80:80"]).is_err());
        assert!(Cli::try_parse_from(["glenda","run","--disk","fs","--ssh","--forward","80:80"]).is_err());
    }

    #[test]
    fn refuse_ambiguous_disk_and_kernel_options() {
        let parse = |args: &[&str]| Cli::parse_args(args.iter().map(std::ffi::OsString::from));
        for args in [
            vec!["glenda", "--disk", "first", "run", "--disk=second"],
            vec!["glenda", "--disk=first", "test", "--disk", "second"],
            vec!["glenda", "run", "--disk", ""],
            vec!["glenda", "run", "--disk", "raw", "--cmdline", "--ssh"],
        ] {
            assert!(parse(&args).is_err(), "{args:?}");
        }
        for value in ["--cmdline=-v", "--cmdline=--disk=literal"] {
            let cli = parse(&["glenda", "--disk=raw", "run", value]).unwrap();
            assert_eq!(cli.disk.as_deref(), Some(Path::new("raw")));
            assert_eq!(cli.cmdline.as_deref(), value.strip_prefix("--cmdline="));
        }
    }

    #[test]
    fn go_kernel_optimization_is_explicit() {
        for action in ["go-diagnostic", "go-chain-diagnostic"] {
            for release in [false, true] {
                let mut args = vec!["glenda", action];
                if release {
                    args.push("--release");
                }
                let cli = Cli::try_parse_from(args).unwrap();
                let (Action::GoDiagnostic(options) | Action::GoChainDiagnostic(options)) =
                    cli.command
                else {
                    panic!("expected Go diagnostic");
                };
                assert_eq!(options.release, release);
            }
        }
    }

    fn workspace() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir(root.join("config")).unwrap();
        fs::write(root.join("Glenda.toml"), "[workspace]\nmembers=[]\n").unwrap();
        fs::write(
            root.join("config/default.toml"),
            include_str!("../../../config/riscv64-uefi-base.toml"),
        )
        .unwrap();
        tmp
    }

    #[test]
    fn missing_config_is_never_created_by_reading() {
        let tmp = workspace();
        assert!(inputs(tmp.path(), None).is_err());
        assert!(inputs(tmp.path(), Some("default")).is_ok());
        assert!(!tmp.path().join("config.toml").exists());
        for bad in ["../escape", "/root", "foo.toml", "bad name", ""] {
            assert!(inputs(tmp.path(), Some(bad)).is_err());
        }
    }

    #[test]
    fn failed_defconfig_retains_existing_product() {
        let tmp = workspace();
        let root = tmp.path();
        install_config(root, "default", false).unwrap();
        install_config(root, "default", false).unwrap();
        let local = root.join("config.toml");
        fs::write(&local, "# local development").unwrap();
        assert!(install_config(root, "default", false).is_err());
        fs::write(root.join("config/bad.toml"), "unknown=true").unwrap();
        assert!(install_config(root, "bad", true).is_err());
        assert_eq!(fs::read_to_string(&local).unwrap(), "# local development");
        install_config(root, "default", true).unwrap();
        assert_eq!(inputs(root, None).unwrap().isa(), Isa::Riscv64);
    }

    #[test]
    fn malformed_products_are_rejected_before_planning() {
        let tmp = workspace();
        let root = tmp.path();
        let good = fs::read_to_string(root.join("config/default.toml")).unwrap();
        for bad in [
            good.replace("cpus = 4", "cpus = 0"),
            good.replace("memory-mib = 2048", "memory-mib = 0"),
            good.replace("[modules]", "[modules]\nmissing='kernel'"),
            good.replace("[bindings]", "[bindings]\nunused='foo/bar'"),
            good.replace("[product]", "[product]\nextra='ignored'"),
            good.replace("targets = [\"riscv64\"]", "targets = ['riscv64','aarch64']"),
            good.replace("system", "modules"),
        ] {
            fs::write(root.join("config/bad.toml"), &bad).unwrap();
            assert!(
                inputs(root, Some("bad")).is_err(),
                "unexpectedly accepted {bad}"
            );
        }
    }

    #[test]
    fn dual_media_and_alpine_require_compatible_systems() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let a = inputs(root, Some("aarch64-uefi")).unwrap();
        let mut r = inputs(root, Some("riscv64-uefi")).unwrap();
        let release = inputs(root, Some("riscv64-uefi-release")).unwrap();
        let base = inputs(root, Some("riscv64-uefi-base")).unwrap();
        assert!(validate_media(&a, &r).is_ok());
        assert!(validate_media(&a, &a).is_err());
        assert!(validate_media(&a, &release).is_err());
        assert!(validate_media(&a, &base).is_err());
        assert!(require_block_driver(&r).is_ok());
        assert!(require_block_driver(&base).is_err());
        r.select("virtio-blk").unwrap();
        assert!(require_block_driver(&r).is_err());
        assert!(validate_media(&a, &r).is_err());
    }

    #[test]
    fn native_bench_is_release_kernel_only() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let mut a = inputs(root, Some("aarch64-uefi-release")).unwrap();
        let mut r = inputs(root, Some("riscv64-uefi-release")).unwrap();
        let mut debug = inputs(root, Some("x86_64-uefi")).unwrap();
        assert!(!build::graph(&a, true).unwrap().contains("native-bench"));
        a.native_bench = true;
        assert!(validate_media(&a, &r).is_err());
        r.native_bench = true;
        validate_media(&a, &r).unwrap();
        debug.native_bench = true;
        assert!(build::graph(&debug, true).is_err());
        let mut la = inputs(root, Some("loongarch64-uefi-release")).unwrap();
        assert_eq!(la.config.qemu.as_ref().unwrap().cpus, Some(1));
        la.native_bench = true;
        validate_media(&a, &la).unwrap();
        for plan in [&a, &r, &la] {
            let graph = build::graph(plan, true).unwrap();
            let mut commands = graph.lines().filter(|line| line.contains("native-bench"));
            let command = commands.next().unwrap();
            assert!(command.contains("--release --features native-bench"));
            assert!(command.contains("--package glenda-entry"));
            assert!(commands.next().is_none());
        }
    }

    #[test]
    fn generic_linux_disk_and_boot_options() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        for arch in ["x86_64", "aarch64", "riscv64", "loongarch64"] {
            let plan = inputs(&root, Some(&format!("{arch}-linux"))).unwrap();
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("my root.ext4");
            let cli = Cli::try_parse_from([
                "glenda",
                "run",
                "--disk",
                path.to_str().unwrap(),
                "-v",
                "--cmdline",
                "console=ttyS0,115200n8 extra=a,b",
                "--shell",
            ])
            .unwrap();
            assert!(cli.check_disk(&plan).is_err());
            let f = fs::File::create(&path).unwrap();
            assert!(cli.check_disk(&plan).is_err());
            f.set_len(256 << 20).unwrap();
            assert!(cli.check_disk(&plan).is_err());
            use std::os::unix::fs::FileExt;
            f.write_all_at(&65536_u32.to_le_bytes(), 1028).unwrap();
            f.write_all_at(&2_u32.to_le_bytes(), 1048).unwrap();
            f.write_all_at(&0xef53_u16.to_le_bytes(), 1080).unwrap();
            cli.check_disk(&plan).unwrap();
            assert!(!cli.alpine_fixture(&root, plan.isa()));
            assert_eq!(
                cli.boot_args().unwrap(),
                "console=ttyS0,115200n8 extra=a,b -v init=/bin/sh"
            );
            let live =
                Cli::try_parse_from(["glenda", "test", "--disk", path.to_str().unwrap(), "--live"])
                    .unwrap();
            assert!(live.check_disk(&plan).is_err());
        }
        let normal = Cli::try_parse_from(["glenda", "--disk", "root.ext4", "run"]).unwrap();
        assert_eq!(normal.boot_args().unwrap(), "");
        for value in [
            "init=relative",
            "init=/bin/../sh",
            "init=/sbin/init init=/bin/sh",
            "root=/dev/vdb",
            "console=tty1",
            "loglevel=trace",
        ] {
            let cli =
                Cli::try_parse_from(["glenda", "run", "--disk", "fs", "--cmdline", value]).unwrap();
            assert!(cli.boot_args().is_err(), "{value}");
        }
        for flag in ["--shell", "--ssh"] {
            let cli = Cli::try_parse_from([
                "glenda",
                "run",
                "--disk",
                "fs",
                flag,
                "--cmdline",
                "init=/sbin/init",
            ])
            .unwrap();
            assert!(cli.boot_args().is_err());
        }
    }

    #[test]
    fn fixture_recognition_follows_the_selected_volume() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = tmp.path().join("target/alpine");
        let arch = lab.join("x86_64");
        fs::create_dir_all(&arch).unwrap();
        let image = arch.join("system.ext4");
        fs::write(&image, b"").unwrap();
        fs::create_dir(arch.join("system")).unwrap();
        fs::write(
            arch.join("system/manifest.json"),
            br#"{"arch":"x86_64","machine":62,"initial_sha256":"test"}"#,
        )
        .unwrap();
        for path in [&lab, &arch, &image] {
            let cli =
                Cli::try_parse_from(["glenda", "test", "--disk", path.to_str().unwrap()]).unwrap();
            assert!(cli.alpine_fixture(tmp.path(), Isa::X86_64));
            assert_eq!(cli.alpine_fixture(tmp.path(), Isa::Aarch64), path == &lab);
        }
    }

    #[test]
    fn mixed_media_routes_each_disk_and_preserves_live_and_offline() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir_in(".").unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let lab = root.join("target/alpine");
        let mixed = root.join("mixed roots");
        fs::create_dir_all(&mixed).unwrap();
        let mut data = [0u8; 4096];
        data[1028] = 1;
        data[1048] = 2;
        data[1080..1082].copy_from_slice(&0xef53u16.to_le_bytes());
        let arches = [Isa::Aarch64, Isa::X86_64, Isa::Riscv64, Isa::Loongarch64];
        let media = media::Media {
            disk: root.join("some image/glenda.img"),
            symbols: arches.map(|arch| (arch, PathBuf::new())).into(),
        };
        for isa in arches {
            let dir = mixed.join(isa.name());
            fs::create_dir_all(dir.join("system")).unwrap();
            fs::write(dir.join("system.ext4"), data).unwrap();
            let info = serde_json::json!({"arch":isa.name(), "machine":isa.machine(),
                "initial_sha256":digest(&data), "distribution":"Debian"});
            fs::write(dir.join("system/manifest.json"), info.to_string()).unwrap();
        }
        let commands = |live: bool| {
            let mut args = vec![
                "glenda",
                "test",
                "--offline",
                "--disk",
                mixed.to_str().unwrap(),
            ];
            if live {
                args.push("--live");
            }
            let cli = Cli::try_parse_from(args).unwrap();
            acceptance_commands(&root, &media, &cli).map(|list| {
                list.iter()
                    .map(|cmd| {
                        assert_eq!(cmd.get_current_dir(), Some(root.as_path()));
                        cmd.get_args()
                            .map(|a| a.to_str().unwrap().to_owned())
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            })
        };
        let debian = commands(true).unwrap();
        assert_eq!(debian.len(), 4);
        for isa in arches {
            assert!(debian.iter().any(|args| args[1] == "tests/debian/check.py"
                && args[2] == isa.name()
                && Path::new(&args[4]) == mixed.join(isa.name()).join("system.ext4")
                && args.last().unwrap() == "--live"));
        }
        let arm = lab.join("aarch64");
        fs::create_dir_all(&lab).unwrap();
        fs::rename(mixed.join("aarch64"), &arm).unwrap();
        symlink(&arm, mixed.join("aarch64")).unwrap();
        let manifest = arm.join("system/manifest.json");
        let mut info: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        info.as_object_mut().unwrap().remove("distribution");
        fs::write(&manifest, info.to_string()).unwrap();
        let group = commands(true).unwrap();
        assert_eq!(group.len(), 4);
        let alpine = group
            .iter()
            .find(|args| args[0] == "tests/alpine/accept.py")
            .unwrap();
        assert_eq!(&alpine[3..], ["--arch", "aarch64", "--offline", "--live"]);
        fs::remove_file(&manifest).unwrap();
        assert!(commands(true).is_err());
        let plain = commands(false).unwrap();
        assert!(
            plain
                .iter()
                .any(|args| args[1] == "tests/boot/rootfs.py" && args[2] == "aarch64")
        );
        assert!(
            !plain
                .iter()
                .any(|args| args.iter().any(|a| a == "--offline" || a == "--live"))
        );
    }

    #[test]
    fn offline_ssh_keeps_relative_raw_or_debian_selection() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let plan = inputs(&root, Some("loongarch64-linux")).unwrap();
        let tmp = tempfile::tempdir_in(".").unwrap();
        let parent = tmp.path().canonicalize().unwrap();
        let folder = parent.join("loongarch64");
        let path = folder.join("system.ext4");
        fs::create_dir_all(folder.join("system")).unwrap();
        fs::File::create(&path).unwrap().set_len(512 << 20).unwrap();
        let media = media::Media {
            disk: root.join("some image/glenda.img"),
            symbols: Default::default(),
        };
        let cwd = std::env::current_dir().unwrap();
        for label in [false, true] {
            if label {
                fs::write(folder.join("system/manifest.json"),
                    br#"{"arch":"loongarch64","machine":258,"initial_sha256":"test","distribution":"Debian"}"#).unwrap();
            }
            for selected in [&parent, &folder, &path] {
                for input in [selected.as_path(), selected.strip_prefix(&cwd).unwrap()] {
                    let cli = Cli::try_parse_from([
                        "glenda",
                        "--offline",
                        "run",
                        "--ssh",
                        "--disk",
                        input.to_str().unwrap(),
                        "-v",
                    ])
                    .unwrap();
                    let disk = disk::resolve(input, plan.isa(), true).unwrap();
                    let cmd = launch_ssh(&plan, &media, &cli, &disk).unwrap();
                    assert_eq!(cmd.get_current_dir(), Some(root.as_path()));
                    let args = cmd
                        .get_args()
                        .map(|a| a.to_str().unwrap())
                        .collect::<Vec<_>>();
                    assert_eq!(
                        args,
                        [
                            "-B",
                            "tools/selfhost/run.py",
                            "loongarch64",
                            "--ssh",
                            "--disk",
                            path.to_str().unwrap(),
                            "--image",
                            media.disk.parent().unwrap().to_str().unwrap(),
                            "--cmdline=",
                            "-v",
                            "--memory-mib",
                            "3072",
                            "--cpus",
                            "4"
                        ]
                    );
                }
            }
        }
    }

    #[test]
    fn ssh_only_runs_with_an_interactive_disk() {
        for args in [
            vec!["run", "--ssh"],
            vec!["run", "--disk", "target/alpine", "--ssh", "--live"],
            vec!["debug", "--disk", "target/alpine", "--ssh"],
            vec!["test", "--disk", "target/alpine", "--ssh"],
            vec![
                "media",
                "a",
                "b",
                "--test",
                "--disk",
                "target/alpine",
                "--ssh",
            ],
        ] {
            assert!(Cli::try_parse_from(["glenda"].into_iter().chain(args)).is_err());
        }
        let cli = Cli::try_parse_from(["glenda", "run", "--disk", "target/alpine"]).unwrap();
        assert!(matches!(cli.command, Action::Run { ssh: false, .. }));
    }

    #[test]
    fn ssh_uses_the_assembled_disk_and_optional_mirror() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let media = media::Media {
            disk: root.join("some image/glenda.img"),
            symbols: Default::default(),
        };
        for (arch, preset) in ["x86_64", "aarch64", "riscv64", "loongarch64"]
            .into_iter()
            .flat_map(|arch| {
                ["linux", "alpine"].map(move |variant| (arch, format!("{arch}-{variant}")))
            })
        {
            let cli = Cli::try_parse_from([
                "glenda",
                "--config",
                &preset,
                "run",
                "--disk",
                "target/alpine",
                "--ssh",
            ])
            .unwrap();
            assert!(matches!(cli.command, Action::Run { ssh: true, .. }));
            let plan = inputs(&root, cli.config.as_deref()).unwrap();
            check_ssh(&plan, None).unwrap();
            if arch == "x86_64" {
                check_ssh(&plan, Some("kvm".as_ref())).unwrap();
                check_ssh(&plan, Some("tcg".as_ref())).unwrap();
                assert!(check_ssh(&plan, Some("other".as_ref())).is_err());
            }
            for offline in [false, true] {
                let cmd = ssh_command(&plan, &media, offline).unwrap();
                let mut expected = vec![
                    PathBuf::from("tools/selfhost/ssh.py"),
                    arch.into(),
                    "--shell".into(),
                    "--image".into(),
                    root.join("some image"),
                ];
                if offline {
                    expected.extend(["--mirror".into(), root.join("target/selfhost-apk")]);
                }
                assert_eq!(cmd.get_current_dir(), Some(root.as_path()));
                assert!(
                    cmd.get_args()
                        .eq(expected.iter().map(|arg| arg.as_os_str()))
                );
            }
            let mut wrong = plan;
            wrong.config.modules.remove("virtio-net");
            assert!(check_ssh(&wrong, None).is_err());
        }
    }

    #[test]
    fn launch_cpu_choices_do_not_change_the_product() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
        for isa in Isa::ALL {
            let mut plan = inputs(root, Some(&format!("{}-linux", isa.name()))).unwrap();
            build::check(&plan).unwrap();
            for action in ["run", "debug"] {
                let parse = |extra: &[&str]| {
                    Cli::try_parse_from(["glenda", action, "--disk", "target/alpine"]
                        .into_iter().chain(extra.iter().copied()))
                };
                assert_eq!(parse(&[]).unwrap().cpus(&plan), 4);
                for n in config::LAUNCH_CPUS {
                    let cli = parse(&["--cpus", &n.to_string()]).unwrap();
                    assert_eq!(cli.cpus(&plan), n);
                    assert_eq!(cli.disk.as_deref(), Some(Path::new("target/alpine")));
                }
                for n in ["0", "65", "999999999999", "01", "+2", "-1", "4,sockets=4", ""] {
                    assert!(parse(&["--cpus", n]).is_err());
                }
                assert!(parse(&["--cpus", "4", "--cpus=8"]).is_err());
                if action == "debug" {
                    assert_eq!(parse(&["--uniprocessor"]).unwrap().cpus(&plan), 1);
                    assert!(parse(&["--cpus=8", "--uniprocessor"]).is_err());
                }
            }
            plan.config.qemu.as_mut().unwrap().cpus = Some(8);
            let cli = Cli::try_parse_from(["glenda", "run", "--disk", "target/alpine"]).unwrap();
            assert_eq!(cli.cpus(&plan), 8);
        }
    }

    #[test]
    fn amd64_media_and_build_targets() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let x = inputs(root, Some("x86_64-alpine")).unwrap();
        let a = inputs(root, Some("aarch64-alpine")).unwrap();
        let r = inputs(root, Some("riscv64-alpine")).unwrap();
        validate_media(&x, &a).unwrap();
        validate_media(&x, &r).unwrap();
        let graph = build::graph(&x, true).unwrap();
        for needle in [
            "x86_64-unknown-none",
            "x86_64-unknown-uefi",
            "-Cno-redzone=yes",
            "--cfg\x1fcurve25519_dalek_backend=\"serial\"",
            "glenda-loader.efi",
            "tools/llgo/build.sh x86_64",
            "services/network/network/build.sh x86_64",
        ] {
            assert!(graph.contains(needle), "missing {needle}");
        }
        assert_eq!(x.isa().platform().unwrap().efi, "BOOTX64.EFI");
        assert_eq!(x.config.qemu.unwrap().cpus, Some(4));
        for args in [
            vec!["glenda", "media", "aarch64-alpine", "riscv64-alpine"],
            vec![
                "glenda",
                "media",
                "x86_64-alpine",
                "aarch64-alpine",
                "riscv64-alpine",
            ],
        ] {
            assert!(Cli::try_parse_from(args).is_ok());
        }
        let live = Cli::try_parse_from([
            "glenda",
            "--offline",
            "media",
            "riscv64-alpine",
            "aarch64-alpine",
            "x86_64-alpine",
            "--test",
            "--disk",
            "target/alpine",
            "--live",
        ])
        .unwrap();
        assert!(
            live.offline && live.disk.as_deref() == Some(Path::new("target/alpine")) && live.live
        );
        assert!(
            matches!(live.command, Action::Media { test: true, presets, sealed } if presets.len() == 3 && sealed.is_empty())
        );
        assert!(Cli::try_parse_from(["glenda", "media", "only-one"]).is_err());
    }

    #[test]
    fn sealed_media_requires_live_alpine_tests_and_three_arguments() {
        let args = [
            "glenda", "media", "a", "b", "c", "--sealed", "image", "report", "pin",
        ];
        let parse = |flags: &[&str]| Cli::try_parse_from(args.iter().chain(flags));
        assert!(parse(&["--test", "--disk", "target/alpine", "--live"]).is_ok());
        assert!(parse(&["--disk", "target/alpine", "--live"]).is_err());
        assert!(parse(&["--test", "--disk", "target/alpine"]).is_err());
        assert!(parse(&["--test", "--live"]).is_err());
        assert!(
            Cli::try_parse_from([
                "glenda",
                "media",
                "a",
                "b",
                "--test",
                "--disk",
                "target/alpine",
                "--live",
                "--sealed",
                "image",
                "report"
            ])
            .is_err()
        );
    }

    #[test]
    fn module_selection_removes_unrelated_targets_and_does_not_form_an_image() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let mut plan = inputs(root, Some("aarch64-uefi")).unwrap();
        assert!(plan.select("not-selected").is_err());
        plan.select("virtio-blk").unwrap();
        let graph = build::graph(&plan, true).unwrap();
        assert!(graph.contains("tools/cpp/build.sh aarch64"));
        for absent in ["tools/llgo/", "glenda-entry", "glenda-loader"] {
            assert!(!graph.contains(absent));
        }
    }
}
