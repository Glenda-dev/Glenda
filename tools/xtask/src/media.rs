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
    assemble_image(inputs,None,None,None,None)
}

pub fn product(inputs:Vec<(&Plan, Artifacts)>, dev_slice:bool, startup:Option<crate::rootfs::Startup>, fabric:Option<Vec<u8>>, output:Option<&Path>)->Result<Media> {
    ensure!(inputs.len() == if dev_slice {1} else {Isa::ALL.len()}, "incomplete system product");
    assemble_image(inputs,Some(dev_slice),startup,fabric,output)
}

fn assemble_image(inputs:Vec<(&Plan, Artifacts)>, dev_slice:Option<bool>, startup:Option<crate::rootfs::Startup>, fabric:Option<Vec<u8>>, output:Option<&Path>)->Result<Media> {
    let plan = inputs.first().context("no inputs")?.0;
    let dest = if let Some(dev) = dev_slice {
        for (i, (current, _)) in inputs.iter().enumerate() {
            for (previous, _) in &inputs[..i] {
                crate::validate_media(previous, current)?;
            }
        }
        let mut path = plan.output("image");
        if let Some(root)=startup.as_ref() {
            path.push(serde_json::to_value(root.boot.personality())?.as_str().context("boot profile")?);
        }
        if fabric.is_some(){path.push("linux-fabric");}
        if dev { path.push("dev-slice"); }
        path
    } else if inputs.len() == 1 {
        plan.output("image")
    } else {
        ensure!(inputs.len() <= 4, "too many media architectures");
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
    // Root archives may contain node-local deployment material. Allow a
    // caller-owned, private directory without bypassing slice validation.
    let dest = output.map(Path::to_owned).unwrap_or(dest);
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
            if let Some(start)=startup.as_ref() {
                let role=start.boot.personality().service().context("missing startup role")?;
                build.modules.len()==p.config.modules.len()+1 && build.modules.contains_key(role) &&
                    p.config.modules.keys().all(|k|build.modules.contains_key(k))
            } else {build.modules.keys().eq(p.config.modules.keys())},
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
    let rescue=plan.rescue();
    let vm=startup.as_ref().filter(|s|s.boot!=crate::rootfs::Boot::Native);
    ensure!(!rescue || (startup.is_none() && dev_slice.is_some()),"rescue requires a standalone system product");
    let mut relocatables=Vec::new();
    let mut ordered:Vec<_>=module_slices.iter().collect();
    if let Some(start)=&startup {
        let role=start.boot.personality().service();
        ordered.sort_by_key(|(name,_)|Some(name.as_str())!=role);
    }
    for (i, (name, set)) in ordered.into_iter().enumerate() {
        let id = i + 2;
        let file = format!("m{id:07}.fat");
        let payload = if rescue {
            let file=archive::wrap_rescue(set,&plan.rescue_contract(name)?)?;
            relocatables.push(file.clone());
            file
        } else {archive::wrap(set)?};
        modules.push(serde_json::json!({"id":id,"name":name,"mode":plan.config.modules.get(name).copied().unwrap_or(crate::Mode::Kernel),"file":file,"sha256":digest(&payload)}));
        if vm.is_some(){continue;}
        fs::write(dir.join(&file), &payload)?;
        extra += payload.len();
        files.push(file);
    }
    let key = crate::approval::key(&plan.root)?;
    let public = hex::encode(key.verifying_key().as_bytes());
    let resolved = serde_json::to_vec_pretty(&plan.connections)?;
    let catalog = digest(&resolved);
    let bindings = plan.resident_bindings(&catalog)?;
    ensure!(fabric.is_none() || (dev_slice.is_some() && startup.is_none() && bindings.is_some()
        && plan.config.modules.contains_key("linux-persona")),"linux fabric product");
    let root_digest=startup.as_ref().map(|s|digest(&s.bytes)).or_else(||fabric.as_deref().map(digest));
    let product = dev_slice.map(|dev|glenda_module::product::Product {
        personality:if fabric.is_some(){glenda_module::product::Personality::LinuxFabric}else{startup.as_ref().map_or(glenda_module::product::Personality::System,|s|s.boot.personality())},
        dev_slice: if dev { plan.isa().machine() } else {0},
        rootfs:root_digest.as_deref(),
        service:if fabric.is_some(){modules.iter().find(|m|m["name"]=="linux-persona").and_then(|m|m["sha256"].as_str())}
            else{startup.as_ref().and_then(|_|modules.first()?.get("sha256")?.as_str())},
    });
    fs::write(dir.join("kernel.fatelf"), &fat)?;
    let has_vm=vm.is_some();
    let minimal=modules.is_empty() && startup.is_none() && dev_slice.is_some();
    let manifest=if let Some(vm)=vm{
        use ed25519_dalek::Signer;
        use glenda_module::assembly::{minimal,chimera::deployment};
        use crate::rootfs::Boot;
        use sha2::{Digest,Sha256};
        let backend=match vm.boot {Boot::Vm1=>1,Boot::XnuVm=>2,Boot::XnuHosted=>3,_=>unreachable!()};
        let bytes=plan.vm_index(&fat,dev_slice==Some(true),&vm.vm,backend)?;
        let index=deployment::parse(&bytes).map_err(anyhow::Error::msg)?;
        let root=Sha256::digest(&vm.bytes).into();
        let mut approval=Vec::from(root);
        approval.extend_from_slice(&key.sign(&deployment::message(&index,&root)).to_bytes());
        deployment::verify(&bytes,&approval,plan.isa().machine(),&public).map_err(anyhow::Error::msg)?;
        let tree=deployment::root(&vm.bytes,&approval).map_err(anyhow::Error::msg)?;
        let monitor=tree.get(deployment::ROOT).map_err(anyhow::Error::msg)?;
        ensure!(modules.len()==1 && modules[0]["sha256"]==digest(monitor),"VM monitor approval");
        for ((_,file),name) in vm.vm.iter().zip(deployment::FILES){
            fs::write(dir.join(name),file)?;
            files.push(name.into());
            extra+=file.len();
        }
        fs::write(dir.join(minimal::APPROVAL_FILE),&approval)?;
        files.push(minimal::APPROVAL_FILE.into());
        fs::write(dir.join("root.cpio"),&vm.bytes)?;
        files.push("root.cpio".into());
        extra+=approval.len()+vm.bytes.len();
        bytes
    }else if rescue {
        use ed25519_dalek::Signer;
        use glenda_module::assembly::{minimal,rescue};
        let bytes=plan.rescue_index(&fat,dev_slice==Some(true),&relocatables)?;
        let message=rescue::message(&bytes,plan.isa().machine()).map_err(anyhow::Error::msg)?;
        let signature=key.sign(&message).to_bytes();
        for isa in slices.keys(){
            rescue::verify(&bytes,&signature,isa.machine(),&public).map_err(anyhow::Error::msg)?;
        }
        fs::write(dir.join(minimal::APPROVAL_FILE),signature)?;
        files.push(minimal::APPROVAL_FILE.into());
        extra+=signature.len();
        bytes
    } else if minimal {
        use ed25519_dalek::Signer;
        use glenda_module::assembly::minimal;
        let running=plan.isa().machine();
        let bytes=minimal::encode(&fat,dev_slice==Some(true));
        let message=minimal::message(&bytes,running).map_err(anyhow::Error::msg)?;
        let signature=key.sign(&message).to_bytes();
        for isa in slices.keys(){
            minimal::verify(&bytes,&signature,isa.machine(),&public).map_err(anyhow::Error::msg)?;
        }
        fs::write(dir.join(minimal::APPROVAL_FILE),signature)?;
        files.push(minimal::APPROVAL_FILE.into());
        extra+=signature.len();
        bytes.to_vec()
    }else{
        let signature = if let Some(role)=product {
            use ed25519_dalek::Signer;
            let hashes=glenda_module::NAMES.map(|name|modules.iter().find(|m|m["name"]==name).and_then(|m|m["sha256"].as_str()));
            let legacy=if role.personality.service().is_some() {
                glenda_module::product::startup_message(&digest(&fat),role.personality,
                    modules.iter().map(|m|(m["name"].as_str().unwrap(),m["sha256"].as_str().unwrap())))
            } else {glenda_module::message(&digest(&fat),hashes,bindings.as_ref())}.map_err(anyhow::Error::msg)?;
            hex::encode(key.sign(&role.bind(&legacy).map_err(anyhow::Error::msg)?).to_bytes())
        } else {
            crate::approval::seal(&key, &digest(&fat), &modules, bindings.as_ref())?
        };
        let mut index = serde_json::json!({"approval":signature,"version":1,"abi":1,"revision":7,"modules":modules,"kernel":"kernel.fatelf","sha256":digest(&fat)});
        if let Some(role)=product {
            index["revision"]=serde_json::json!(10);
            index["product"]=serde_json::to_value(role)?;
        }
        if let Some(policy) = bindings {
            index["bindings"] = serde_json::to_value(policy)?;
        }
        let manifest = serde_json::to_vec(&index)?;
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
        if let Some(data) = startup.map(|s|s.bytes).or(fabric) {
            let role=approval.product().context("missing startup approval")?;
            role.check_machine(plan.isa().machine()).map_err(anyhow::Error::msg)?;
            role.root(&data).map_err(anyhow::Error::msg)?;
            fs::write(dir.join("root.cpio"),&data)?;
            extra+=data.len();
            files.push("root.cpio".into());
        }
        drop(approval);
        manifest
    };
    fs::write(dir.join("boot.index"),&manifest)?;
    if let Some(role)=product {
        let report=serde_json::json!({"build_revision":2,"index_format":if minimal || rescue || has_vm {"GMI1"} else {"JSON"},"product":role,"running":plan.isa(),"slices":slices.keys().collect::<Vec<_>>(),"kernel":digest(&fat),"index":digest(&manifest)});
        atomic(&dest.join("product.json"),&serde_json::to_vec_pretty(&report)?)?;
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
