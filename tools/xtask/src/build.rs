use crate::config::{Isa, Kind, Mode, Plan};
use crate::{archive, atomic, digest, exec, stage};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub struct Platform {
    pub kernel: &'static str,
    pub loader: &'static str,
    pub efi: &'static str,
    pub firmware: &'static str,
    pub vars: &'static str,
}

impl Isa {
    pub fn platform(self) -> Result<Platform> {
        Ok(match self {
            Self::X86_64 => Platform {
                kernel: "x86_64-unknown-none",
                loader: "x86_64-unknown-uefi",
                efi: "BOOTX64.EFI",
                firmware: "x64/OVMF_CODE.4m.fd",
                vars: "x64/OVMF_VARS.4m.fd",
            },
            Self::Aarch64 => Platform {
                kernel: "aarch64-unknown-none-softfloat",
                loader: "aarch64-unknown-uefi",
                efi: "BOOTAA64.EFI",
                firmware: "aarch64/QEMU_EFI.fd",
                vars: "aarch64/QEMU_VARS.fd",
            },
            Self::Riscv64 => Platform {
                kernel: "riscv64imac-unknown-none-elf",
                loader: "riscv64imac-unknown-none-elf",
                efi: "BOOTRISCV64.EFI",
                firmware: "riscv64/RISCV_VIRT_CODE.fd",
                vars: "riscv64/RISCV_VIRT_VARS.fd",
            },
            Self::Loongarch64 => Platform {
                kernel: "loongarch64-unknown-none-softfloat",
                loader: "loongarch64-unknown-none-softfloat",
                efi: "BOOTLOONGARCH64.EFI",
                firmware: "loongarch64/QEMU_EFI.fd",
                vars: "loongarch64/QEMU_VARS.fd",
            },
        })
    }
}

fn tool(name: &str) -> Result<()> {
    ensure!(
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .any(|dir| dir.join(name).is_file()),
        "missing host tool {name}"
    );
    Ok(())
}

fn adapter(name: &str) -> Result<(&'static str, &'static str)> {
    Ok(match name {
        "execution" => ("services/executive/execution", "go"),
        "ext4" => ("services/fs/ext4", "go"),
        "views" => ("services/fs/views", "go"),
        "vfs" => ("services/fs/vfs", "go"),
        "linux-persona" => ("services/persona/linux", "go"),
        "communication" => ("services/unix/communication", "go"),
        "storage" => ("services/storage/storage", "go"),
        "event" => ("services/executive/event", "go"),
        "time" => ("services/executive/time", "go"),
        "memory" => ("services/executive/memory", "go"),
        "system" => ("services/management/system", "go"),
        "device" => ("services/management/device", "go"),
        "domain" => ("services/executive/domain", "go"),
        "partition" => ("services/executive/partition", "go"),
        "resource" => ("services/executive/resource", "go"),
        "console" => ("services/io/console", "go"),
        "unix-process" => ("services/unix/unix-process", "go"),
        "unix-files" => ("services/unix/unix-files", "go"),
        "unix-wait" => ("services/unix/unix-wait", "go"),
        "unix-socket" => ("services/unix/unix-socket", "go"),
        "unix-terminal" => ("services/unix/unix-terminal", "go"),
        "network" => ("services/network/network", "go"),
        "virtio-net" => ("drivers/net/virtio-net", "cpp"),
        "virtio-blk" => ("drivers/storage/virtio-blk", "cpp"),
        _ => bail!("unsupported module {name}"),
    })
}

pub fn check(plan: &Plan) -> Result<()> {
    plan.resident_bindings(&digest(&serde_json::to_vec_pretty(&plan.connections)?))?;
    let platform = plan.isa().platform()?;
    if plan.isa() == Isa::Loongarch64 {
        ensure!(
            plan.config.qemu.as_ref().and_then(|q| q.cpus) == Some(1),
            "LoongArch64 currently supports the single-CPU UEFI configuration"
        );
    }
    for (name, mode) in &plan.config.modules {
        ensure!(
            glenda_module::NAMES.contains(&name.as_str()) && *mode == Mode::Kernel,
            "unavailable module adapter for {name}/{mode:?}"
        );
        let native = &plan.native[name];
        let (path, language) = adapter(name)?;
        ensure!(
            native.path == plan.root.join(path) && native.language == language,
            "unsupported implementation of {name}"
        );
        for tool_name in ["clang", "ld.lld", "llvm-readelf", "llvm-nm", "sha256sum"] {
            tool(tool_name)?;
        }
        if language == "go" {
            tool("go")?;
        } else {
            tool("cmake")?;
        }
    }
    for name in ["cargo", "rustc", "ninja"] {
        tool(name)?;
    }
    for triple in [platform.kernel, platform.loader] {
        let out = Command::new("rustc")
            .args(["--print", "target-libdir", "--target", triple])
            .output()?;
        ensure!(
            out.status.success() && Path::new(String::from_utf8(out.stdout)?.trim()).is_dir(),
            "missing target. Run rustup target add {triple}"
        );
    }
    if plan.isa() == Isa::Riscv64 && !genfw(plan).is_file() {
        for name in ["sh", "tar", "make", "gcc", "sha256sum", "flock"] {
            tool(name)?;
        }
        ensure!(
            plan.root.join("tools/prepare-genfw.sh").is_file(),
            "missing GenFw source preparation"
        );
    }
    ensure!(
        plan.dependencies.is_empty(),
        "no SDK sources configured for {}",
        plan.dependencies.join(", ")
    );
    check_inputs(
        &plan.root,
        plan.config.modules.keys().any(|name| plan.native[name].language == "cpp"),
    )
}

// The loader and kernel share these Cargo inputs even on a system without
// a resident module. Only a selected C++ transport needs the device headers.
const PLATFORM_INPUTS: &[&str] = &[
    "boot/loader/Cargo.toml",
    "boot/options/Cargo.toml",
    "boot/options/src/hardware.rs",
    "drivers/interrupt/Cargo.toml",
    "drivers/interrupt/src/lib.rs",
    "drivers/serial/Cargo.toml",
    "drivers/serial/src/lib.rs",
    "kernel/entry/Cargo.toml",
    "kernel/entry/kernel.ld",
    "runtime/module/build.rs",
];
const VIRTIO_INPUTS: &[&str] = &[
    "libs/virtio/grant.hpp",
    "libs/virtio/mmio.hpp",
    "libs/virtio/pci.hpp",
    "libs/virtio/split.hpp",
];

fn check_inputs(root: &Path, virtio: bool) -> Result<()> {
    let headers = if virtio { VIRTIO_INPUTS } else { &[] };
    for file in PLATFORM_INPUTS.iter().chain(headers) {
        ensure!(root.join(file).is_file(), "missing build input {file}");
    }
    Ok(())
}

#[test]
fn check_platform_inputs_before_starting_build() {
    let temp = tempfile::tempdir().unwrap();
    for &file in PLATFORM_INPUTS.iter().chain(VIRTIO_INPUTS) {
        let path = temp.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    check_inputs(temp.path(), true).unwrap();
    fs::remove_file(temp.path().join("libs/virtio/grant.hpp")).unwrap();
    assert!(check_inputs(temp.path(), true).unwrap_err().to_string().contains("grant.hpp"));
    check_inputs(temp.path(), false).unwrap();
    for &file in PLATFORM_INPUTS {
        let path = temp.path().join(file);
        fs::remove_file(&path).unwrap();
        assert!(check_inputs(temp.path(), false).unwrap_err().to_string().contains(file));
        fs::write(path, "").unwrap();
    }
}

fn genfw(plan: &Plan) -> PathBuf {
    env::var_os("GLENDA_GENFW")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            plan.root
                .join("target/host/tools/edk2/BaseTools/Source/C/bin/GenFw")
        })
}

fn convert_loader(tool: &Path, loader_dir: &Path, output: &Path) -> Result<Command> {
    // GenFw writes its input argument verbatim into the CodeView record.
    // Resolve relative tool overrides before changing the child's directory.
    let mut cmd = Command::new(if tool.components().count() > 1 {
        std::path::absolute(tool)?
    } else {
        tool.to_owned()
    });
    cmd.current_dir(loader_dir)
        .args(["-e", "UEFI_APPLICATION", "-o"])
        .arg(output)
        .arg("glenda-loader");
    Ok(cmd)
}

pub struct Artifacts {
    pub modules: BTreeMap<String, Vec<u8>>,
    pub system: Option<Binaries>,
}

pub struct Binaries {
    pub kernel: Vec<u8>,
    pub loader: Vec<u8>,
    pub kernel_path: PathBuf,
}

fn build_jobs() -> Result<Option<usize>> {
    match env::var("GLENDA_BUILD_JOBS") {
        Err(env::VarError::NotPresent) => Ok(None),
        value => {
            let jobs = value?
                .parse::<usize>()
                .context("invalid GLENDA_BUILD_JOBS")?;
            ensure!(jobs > 0, "GLENDA_BUILD_JOBS must be positive");
            Ok(Some(jobs))
        }
    }
}

pub fn graph(plan: &Plan, offline: bool) -> Result<String> {
    graph_for_jobs(plan, offline, build_jobs()?)
}

fn graph_for_jobs(plan: &Plan, offline: bool, jobs: Option<usize>) -> Result<String> {
    let isa = plan.isa();
    let platform = isa.platform()?;
    let dir = plan
        .output("cargo")
        .strip_prefix(&plan.root)?
        .to_str()
        .context("output path")?
        .to_owned();
    let builddir = plan
        .output("plan")
        .strip_prefix(&plan.root)?
        .to_str()
        .context("build path")?
        .to_owned();
    let mut graph = format!(
        "# Generated by glenda. Cargo owns fine-grained dependency tracking.\nbuilddir = {builddir}\nbuild always: phony\n"
    );
    let net = if offline { "--offline" } else { "" };
    // A serial self-build can spend over an hour inside one Cargo invocation.
    // Let SSH see each diagnostic immediately without interleaving parallel jobs.
    let cargo_pool = if jobs == Some(1) {
        "  pool = console\n"
    } else {
        ""
    };
    let mut leaves = std::collections::BTreeSet::new();
    for name in plan.config.modules.keys() {
        let (source, lang) = adapter(name)?;
        let tool = match name.as_str() {
            "network" => "services/network/network/build.sh",
            "virtio-net" => "tools/cpp/net.sh",
            _ if lang == "go" => "tools/llgo/build.sh",
            _ => "tools/cpp/build.sh",
        };
        let service = if lang == "go" && name != "execution" && name != "network" {
            format!(" {source}/guest")
        } else {
            String::new()
        };
        let out = format!("{dir}/modules/{name}.elf");
        if plan.rescue() {
            graph.push_str(&format!("rule {name}\n  command = bash tools/llgo/rescue/build.sh {} $out {name} {dir}/modules/{name}.abi\n  description = rescue {name} {}\nbuild {out}: {name} always\n",isa.name(),isa.name()));
            continue;
        }
        // A fresh producer per selected variant, shared only inside this graph.
        // The execution bootstrap has no runtime dependency.
        let mut leaf = String::new();
        if lang == "go" && name != "execution" {
            let variant = if matches!(isa, Isa::Aarch64 | Isa::X86_64)
                && matches!(name.as_str(), "ext4" | "storage")
            {
                "crc32c"
            } else {
                "normal"
            };
            let object = format!("{dir}/modules/leaf-{}-{variant}.o", isa.name());
            if leaves.insert(variant) {
                graph.push_str(&format!(
                    "rule leaf_{variant}\n  command = bash tools/llgo/leaf.sh {} {variant} $out\n  description = leaf {variant} {}\nbuild {object}: leaf_{variant} always | tools/llgo/leaf.sh runtime/go/leaf.rs runtime/go/crc32c.rs runtime/go/crc32c_x86.rs\n",
                    isa.name(), isa.name()
                ));
            }
            leaf = format!(" {object}");
        }
        let pool = if name == "network" { cargo_pool } else { "" };
        graph.push_str(&format!("rule {name}\n  command = {tool} {} $out{service}{leaf}\n  description = {name} {}\n{pool}  restat = 1\nbuild {out}: {name} always{leaf}\n",isa.name(),isa.name()));
    }
    if plan.config.product.kind == Kind::Modules {
        return Ok(graph);
    }
    ensure!(
        !plan.root.as_os_str().as_encoded_bytes().contains(&0x1f),
        "workspace path contains Cargo's rustflag separator"
    );
    for (rule, target, package, bin, profile) in [
        (
            "kernel",
            platform.kernel,
            "glenda-entry",
            "glenda-kernel",
            plan.profile(),
        ),
        (
            "loader",
            platform.loader,
            "glenda-loader",
            if !matches!(isa, Isa::Riscv64 | Isa::Loongarch64) {
                "glenda-loader.efi"
            } else {
                "glenda-loader"
            },
            "release",
        ),
    ] {
        let flags = match (rule, isa) {
            ("loader", Isa::Loongarch64) => "-Crelocation-model=pic",
            ("kernel", Isa::Riscv64) => "-Ccode-model=medium -Crelocation-model=static",
            ("loader", Isa::X86_64) => r#"--cfg curve25519_dalek_backend="serial""#,
            ("kernel", Isa::X86_64) => {
                // Bare-metal x86_64 disables SIMD registers for kernel entry.
                r#"-Ccode-model=kernel -Crelocation-model=static -Cno-redzone=yes --cfg curve25519_dalek_backend="serial""#
            }
            _ => "",
        };
        let opt = if rule == "kernel" && plan.native_bench {
            ensure!(profile == "release", "benchmark requires release kernels");
            "--release --features native-bench"
        } else if profile == "release" {
            "--release"
        } else {
            ""
        };
        // Cargo splits plain RUSTFLAGS on whitespace. Encode the fixed arguments
        // and append one path argument, expanded by the shell in Ninja's cwd.
        let flags = flags
            .split_ascii_whitespace()
            .chain(["--remap-path-prefix="])
            .collect::<Vec<_>>()
            .join("\x1f");
        graph.push_str(&format!("rule {rule}\n  command = env -u RUSTFLAGS CARGO_ENCODED_RUSTFLAGS='{flags}'\"$$(pwd -P)\"=/glenda cargo build {net} {opt} --target-dir {dir}/{rule} --package {package} --target {target}\n  description = {rule} {target} {profile}\n{cargo_pool}  restat = 1\nbuild {dir}/{rule}/{target}/{profile}/{bin}: {rule} always\n"));
    }
    Ok(graph)
}

pub fn compile(plan: &Plan, offline: bool, revision: Option<&str>) -> Result<Artifacts> {
    let isa = plan.isa();
    let platform = isa.platform()?;

    let ninja = plan.output("plan").join("build.ninja");
    let jobs = build_jobs()?;
    atomic(&ninja, graph_for_jobs(plan, offline, jobs)?.as_bytes())?;
    let generated = plan.output("gen").join("kernel/interfaces");
    plan.catalog.generate(&generated)?;
    if plan.config.product.kind == Kind::System && isa == Isa::Riscv64 && !genfw(plan).is_file() {
        let mut prepare = Command::new("sh");
        prepare.arg(plan.root.join("tools/prepare-genfw.sh"));
        if offline {
            prepare.arg("--offline");
        }
        stage(3, exec(&mut prepare))?;
    }
    if plan.rescue() {
        for name in plan.config.modules.keys(){
            atomic(&plan.output("cargo").join("modules").join(format!("{name}.abi")), &plan.rescue_contract(name)?)?;
        }
    }
    let mut job = Command::new("ninja");
    job.current_dir(&plan.root).arg("-f").arg(&ninja);
    if let Some(count) = jobs {
        job.arg("-j").arg(count.to_string());
    }
    if let Some(rev) = revision {
        job.env("GLENDA_LLGO_REV", rev);
    }
    let public = hex::encode(crate::approval::key(&plan.root)?.verifying_key().as_bytes());
    job.env("GLENDA_MODULE_PUBLIC", &public);
    exec(&mut job)?;
    let mut modules = BTreeMap::new();
    for name in plan.config.modules.keys() {
        let bytes = fs::read(
            plan.output("cargo")
                .join("modules")
                .join(format!("{name}.elf")),
        )?;
        if plan.rescue() {
            use glenda_module::assembly::{Contract,rescue};
            let record=plan.rescue_contract(name)?;
            let contract=Contract::parse(&record).map_err(anyhow::Error::msg)?;
            rescue::validate(contract,&bytes,isa.machine()).map_err(anyhow::Error::msg)?;
        } else {
        let mut pages = vec![0; glenda_module::MAX_IMAGE as usize];
        glenda_module::materialize(&bytes, isa.machine(), 0x10000000, &mut pages)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("invalid {name} slice"))?;
        }
        atomic(
            &plan
                .output("bin")
                .join("kernel")
                .join(name)
                .join("module.elf"),
            &bytes,
        )?;
        modules.insert(name.clone(), bytes);
    }
    if plan.config.product.kind == Kind::Modules {
        return Ok(Artifacts {
            modules,
            system: None,
        });
    }
    let target = plan.output("cargo");
    let binary = target
        .join("kernel")
        .join(platform.kernel)
        .join(plan.profile())
        .join("glenda-kernel");
    let kernel = fs::read(&binary).with_context(|| binary.display().to_string())?;
    let entry = stage(5, archive::kernel(&kernel, isa))?;
    let loader_dir = target.join("loader").join(platform.loader).join("release");
    let loader = if isa == Isa::Loongarch64 {
        crate::loong_pe::convert(&fs::read(loader_dir.join("glenda-loader"))?)?
    } else if isa != Isa::Riscv64 {
        fs::read(loader_dir.join("glenda-loader.efi"))?
    } else {
        let temp = tempfile::tempdir_in(&loader_dir)?;
        let output = temp.path().join(platform.efi);
        exec(&mut convert_loader(&genfw(plan), &loader_dir, &output)?)?;
        fs::read(output)?
    };
    stage(5, archive::firmware(&loader, isa))?;
    let dest = plan.output("bin").join("system");
    let kernel_path = dest.join("kernel.elf");
    atomic(&kernel_path, &kernel)?;
    atomic(&dest.join(platform.efi), &loader)?;
    let metadata = serde_json::json!({"isa":isa,"entry":format!("{entry:#018x}"),"kernel_sha256":digest(&kernel),"efi_sha256":digest(&loader),"modules":plan.config.modules,"llgo":revision,"module_public":public});
    atomic(
        &dest.join("checked.json"),
        &serde_json::to_vec_pretty(&metadata)?,
    )?;
    println!(
        "{} checked {} at {entry:#018x}",
        isa.name(),
        kernel_path.display()
    );
    Ok(Artifacts {
        modules,
        system: Some(Binaries {
            kernel,
            loader,
            kernel_path,
        }),
    })
}

/// Resolve NewGen once before dispatching any target jobs.
pub fn resolve(plan: &Plan, offline: bool) -> Result<Option<String>> {
    if plan.config.modules.contains_key("network") && !offline {
        crate::exec(Command::new("cargo").current_dir(&plan.root).args([
            "fetch",
            "--locked",
            "--manifest-path",
            "services/network/network/Cargo.toml",
        ]))?;
    }
    if !plan.native.values().any(|m| m.language == "go") {
        return Ok(None);
    }
    resolve_llgo(&plan.root, offline, false).map(Some)
}

pub fn resolve_llgo(root: &Path, offline: bool, diagnostic: bool) -> Result<String> {
    let result = Command::new(root.join("tools/llgo/resolve.sh"))
        .current_dir(root)
        .arg(if offline { "--offline" } else { "--online" })
        .args(diagnostic.then_some("--diagnostic"))
        .stderr(std::process::Stdio::inherit())
        .output()?;
    ensure!(result.status.success(), "LLGo revision resolution failed");
    let revision = String::from_utf8(result.stdout)?.trim().to_owned();
    ensure!(
        revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid LLGo revision"
    );
    println!("LLGo NewGen dev {revision}");
    Ok(revision)
}

#[test]
fn rustflags_preserve_workspace_as_one_argument() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("space ' $HOME \" test");
    fs::create_dir(&cwd).unwrap();
    let remap = format!(
        "--remap-path-prefix={}=/glenda",
        cwd.canonicalize().unwrap().display()
    );
    for arch in ["aarch64", "riscv64", "x86_64", "loongarch64"] {
        let plan = crate::inputs(root, Some(&format!("{arch}-alpine"))).unwrap();
        let graph = graph_for_jobs(&plan, true, None).unwrap();
        let commands: Vec<_> = graph
            .lines()
            .filter_map(|line| {
                line.strip_prefix("  command = ")?
                    .split_once(" cargo build ")
                    .map(|(env, _)| env)
            })
            .collect();
        assert_eq!(commands.len(), 2);
        for (i, prefix) in commands.into_iter().enumerate() {
            // Expand Ninja's literal dollar escape and probe the child environment.
            let probe = format!(
                "{} sh -c 'test -z \"${{RUSTFLAGS+x}}\" && printf %s \"$CARGO_ENCODED_RUSTFLAGS\"'",
                prefix.replace("$$", "$")
            );
            let out = Command::new("sh")
                .current_dir(&cwd)
                .env("RUSTFLAGS", "inherited")
                .env("CARGO_ENCODED_RUSTFLAGS", "inherited")
                .args(["-c", &probe])
                .output()
                .unwrap();
            assert!(out.status.success());
            let flags = std::str::from_utf8(&out.stdout).unwrap();
            let mut args: Vec<_> = flags.split('\x1f').collect();
            assert_eq!(args.pop(), Some(remap.as_str()));
            match (i, arch) {
                (0, "riscv64") => {
                    assert_eq!(args, ["-Ccode-model=medium", "-Crelocation-model=static"])
                }
                (0, "x86_64") => assert_eq!(
                    args,
                    [
                        "-Ccode-model=kernel",
                        "-Crelocation-model=static",
                        "-Cno-redzone=yes",
                        "--cfg",
                        r#"curve25519_dalek_backend="serial""#
                    ]
                ),
                (1, "x86_64") => {
                    assert_eq!(args, ["--cfg", r#"curve25519_dalek_backend="serial""#])
                }
                (1, "loongarch64") => assert_eq!(args, ["-Crelocation-model=pic"]),
                _ => assert!(args.is_empty()),
            }
        }
    }
}

#[test]
fn genfw_uses_stable_input_name() {
    let dir = Path::new("/workspace with spaces/loader");
    let out = dir.join("temp/BOOTRISCV64.EFI");
    let tool = Path::new("relative tools/GenFw");
    let cmd = convert_loader(tool, dir, &out).unwrap();
    assert_eq!(cmd.get_current_dir(), Some(dir));
    assert_eq!(cmd.get_program(), std::path::absolute(tool).unwrap());
    assert_eq!(cmd.get_args().nth(3), Some(out.as_os_str()));
    assert_eq!(cmd.get_args().last().unwrap(), "glenda-loader");
}

#[test]
fn serial_cargo_progress_reaches_ssh() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    for arch in ["aarch64", "riscv64", "x86_64"] {
        let plan = crate::inputs(root, Some(&format!("{arch}-alpine"))).unwrap();
        let serial = graph_for_jobs(&plan, true, Some(1)).unwrap();
        let parallel = graph_for_jobs(&plan, true, Some(4)).unwrap();
        let marker = "  pool = console\n";
        let streamed: Vec<_> = serial
            .split("rule ")
            .filter(|rule| rule.contains(marker))
            .map(|rule| rule.lines().next().unwrap())
            .collect();
        assert_eq!(streamed, ["network", "kernel", "loader"]);
        assert_eq!(serial.replace(marker, ""), parallel);
        assert_eq!(parallel, graph_for_jobs(&plan, true, None).unwrap());
    }
}

#[test]
fn leaf_producers_follow_selected_consumers() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    for arch in ["aarch64", "riscv64", "x86_64"] {
        let preset = format!("{arch}-alpine");
        let plan = crate::inputs(root, Some(&preset)).unwrap();
        let all = graph(&plan, true).unwrap();
        let producers = |g: &str| g.matches("rule leaf_").count();
        assert_eq!(
            producers(&all),
            if matches!(arch, "aarch64" | "x86_64") {
                2
            } else {
                1
            }
        );
        for name in [
            "execution",
            "virtio-blk",
            "ext4",
            "storage",
            "network",
            "time",
        ] {
            let mut one = crate::inputs(root, Some(&preset)).unwrap();
            one.select(name).unwrap();
            let g = graph(&one, true).unwrap();
            if matches!(name, "execution" | "virtio-blk") {
                assert_eq!(producers(&g), 0);
                continue;
            }
            assert_eq!(producers(&g), 1);
            let kind = if matches!(arch, "aarch64" | "x86_64") && matches!(name, "ext4" | "storage")
            {
                "crc32c"
            } else {
                "normal"
            };
            let obj = format!("leaf-{arch}-{kind}.o");
            for text in [&g, &all] {
                assert!(text.contains(&format!("{obj}: leaf_{kind} always")));
                assert!(text.lines().any(|line| {
                    line.contains(&format!("/{name}.elf: {name} always ")) && line.ends_with(&obj)
                }));
            }
        }
    }
}
