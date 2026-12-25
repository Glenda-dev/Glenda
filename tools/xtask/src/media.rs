//! Assemble a partitioned image without mounting filesystems on the host.
use crate::{
    archive, atomic,
    build::Artifacts,
    config::{Isa, Plan},
    digest, exec,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub struct Media {
    pub disk: PathBuf,
    pub symbols: BTreeMap<Isa, PathBuf>,
}

const MIB: u64 = 1024 * 1024;
const START: u64 = 2048;

fn esp(disk: &Path, dir: &Path, efi: &[&str], files: &[String], payload: u64) -> Result<()> {
    let size = 96 + payload.div_ceil(MIB);
    File::create(disk)?.set_len((size + 2) * MIB)?;
    let mut partition = Command::new("sfdisk")
        .args([
            "--no-reread",
            "--no-tell-kernel",
            "--quiet",
            "--wipe",
            "never",
        ])
        .arg(disk)
        .stdin(Stdio::piped())
        .spawn()
        .context("start sfdisk")?;
    let sectors = size * 2048;
    writeln!(
        partition.stdin.take().context("sfdisk stdin")?,
        "label: gpt\nlabel-id: 14703ca5-c0d8-4d2d-a692-0926ff0fab4c\nstart={START}, size={sectors}, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, uuid=1d0b3705-8d9e-4e4f-9b45-c2c28aa73b3e, name=Glenda"
    )?;
    ensure!(partition.wait()?.success(), "partition ESP");
    let location = format!("{}@@{MIB}", disk.display());
    // FAT directory times would otherwise change the evidence hash even
    // when every sealed byte is identical. Use a representable UTC date.
    let epoch = std::env::var_os("SOURCE_DATE_EPOCH").unwrap_or_else(|| "946684800".into());
    let run = |name: &str| {
        let mut cmd = Command::new(name);
        cmd.env("MTOOLSRC", "/dev/null")
            .env("SOURCE_DATE_EPOCH", &epoch)
            .env("TZ", "UTC")
            .arg("-i")
            .arg(&location);
        cmd
    };
    exec(run("mformat").args([
        "-F",
        "-T",
        &sectors.to_string(),
        "-H",
        &START.to_string(),
        "-N",
        "0x474c4431",
        "-v",
        "GLENDA",
        "::",
    ]))?;
    exec(run("mmd").args(["::/EFI", "::/EFI/BOOT", "::/Glenda"]))?;
    for loader in efi {
        exec(
            run("mcopy")
                .arg(dir.join(loader))
                .arg(format!("::/EFI/BOOT/{loader}")),
        )?;
    }
    for name in files {
        exec(
            run("mcopy")
                .arg(dir.join(name))
                .arg(format!("::/Glenda/{name}")),
        )?;
    }
    // Re-open the ESP to catch truncated or incorrectly located writes.
    for path in efi
        .iter()
        .map(|n| format!("EFI/BOOT/{n}"))
        .chain(files.iter().map(|n| format!("Glenda/{n}")))
    {
        let out = run("mcopy").arg(format!("::/{path}")).arg("-").output()?;
        let name = Path::new(&path).file_name().context("ESP name")?;
        ensure!(
            out.status.success() && out.stdout == fs::read(dir.join(name))?,
            "ESP readback failed for {path}"
        );
    }
    Ok(())
}

pub fn assemble(inputs: Vec<(&Plan, Artifacts)>) -> Result<Media> {
    let plan = inputs.first().context("no inputs")?.0;
    let dest = if inputs.len() == 1 {
        plan.output("image")
    } else {
        ensure!(inputs.len() <= 3, "too many media architectures");
        for (i, (current, _)) in inputs.iter().enumerate() {
            for (previous, _) in &inputs[..i] {
                crate::validate_media(previous, current)?;
            }
        }
        plan.root
            .join(if plan.native_bench {
                "target/image/glenda-ipc-bench"
            } else if plan
                .config
                .modules
                .contains_key(glenda_module::GO_DIAGNOSTIC)
            {
                "target/image/glenda-go-diagnostic"
            } else if plan.config.modules.contains_key(glenda_module::GO_CHAIN[0]) {
                "target/image/glenda-go-chain-diagnostic"
            } else if plan.config.modules.contains_key("linux-persona") {
                "target/image/glenda-alpine"
            } else {
                "target/image/glenda-uefi"
            })
            .join(plan.profile())
            .join("universal")
    };
    fs::create_dir_all(&dest)?;
    let staging = tempfile::tempdir_in(&dest)?;
    let dir = staging.path();
    let mut slices = BTreeMap::new();
    let mut symbols = BTreeMap::new();
    let mut entries = BTreeMap::new();
    let mut efi = Vec::new();
    let mut module_slices = BTreeMap::<String, BTreeMap<Isa, Vec<u8>>>::new();
    let mut extra = 0;
    for (p, build) in inputs {
        let bin = build.system.context("media requires system products")?;
        let isa = p.isa();
        let name = isa.platform()?.efi;
        fs::write(dir.join(name), &bin.loader)?;
        efi.push(name);
        extra += bin.loader.len();
        entries.insert(isa,serde_json::json!({"machine":isa.machine(),"loader":name,"loader_sha256":digest(&bin.loader),"kernel_sha256":digest(&bin.kernel)}));
        symbols.insert(isa, bin.kernel_path);
        ensure!(
            build.modules.keys().eq(p.config.modules.keys()),
            "module set incomplete"
        );
        for (module, elf) in build.modules {
            module_slices.entry(module).or_default().insert(isa, elf);
        }
        slices.insert(isa, bin.kernel);
    }
    efi.sort();
    let fat = archive::wrap(&slices)?;
    let mut files = vec![String::from("kernel.fatelf"), String::from("boot.index")];
    let mut modules = Vec::new();
    for (i, (name, set)) in module_slices.iter().enumerate() {
        let id = i + 2;
        let file = format!("m{id:07}.fat");
        let payload = archive::wrap(set)?;
        modules.push(serde_json::json!({"id":id,"name":name,"mode":plan.config.modules[name],"file":file,"sha256":digest(&payload)}));
        fs::write(dir.join(&file), &payload)?;
        extra += payload.len();
        files.push(file);
    }
    let key = crate::approval::key(&plan.root)?;
    let public = hex::encode(key.verifying_key().as_bytes());
    let resolved = serde_json::to_vec_pretty(&plan.connections)?;
    let catalog = digest(&resolved);
    let bindings = plan.resident_bindings(&catalog)?;
    let signature = crate::approval::seal(&key, &digest(&fat), &modules, bindings.as_ref())?;
    let mut index = serde_json::json!({"approval":signature,"version":1,"abi":1,"revision":7,"modules":modules,"kernel":"kernel.fatelf","sha256":digest(&fat)});
    if let Some(policy) = bindings {
        index["bindings"] = serde_json::to_value(policy)?;
    }
    fs::write(dir.join("kernel.fatelf"), &fat)?;
    let manifest = serde_json::to_vec(&index)?;
    fs::write(dir.join("boot.index"), &manifest)?;
    let approval = glenda_module::Approval::verify(&manifest, module_slices.len(), &public)
        .map_err(anyhow::Error::msg)?;
    for isa in slices.keys() {
        let mut scratch = vec![0u8; glenda_module::MAX_IMAGE as usize];
        for (i, file) in files.iter().enumerate().skip(2) {
            let data = fs::read(dir.join(file))?;
            approval
                .load(i as u32, &data, isa.machine(), 0x10000000, &mut scratch)
                .map_err(anyhow::Error::msg)?;
        }
    }
    let name = "glenda.img";
    esp(
        &dir.join(name),
        dir,
        &efi,
        &files,
        (fat.len() + extra) as u64,
    )?;
    atomic(
        &dest.join("slices.json"),
        &serde_json::to_vec_pretty(&entries)?,
    )?;
    if bindings.is_some() {
        atomic(&dest.join("bindings.json"), &resolved)?;
    }
    let disk = dest.join(name);
    for f in efi.into_iter().chain(files.iter().map(String::as_str)) {
        atomic(&dest.join(f), &fs::read(dir.join(f))?)?;
    }
    fs::rename(dir.join(name), &disk)?;
    println!(
        "{} ISA(s), kernel FatELF SHA-256 {}\n{}",
        slices.len(),
        digest(&fat),
        disk.display()
    );
    Ok(Media { disk, symbols })
}
