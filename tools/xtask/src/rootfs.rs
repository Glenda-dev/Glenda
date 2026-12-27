//! Immutable startup roots. Source trees contain ordinary files, never host
//! paths to be resolved by the guest. Multiple ISA versions of the same
//! executable live under <isa>/<path> and become one FatELF at <path>.
#[path="rootfs_chimera.rs"]
mod chimera;
use crate::{ImageOptions, archive, build::Artifacts, config::{Isa, Kind, Plan}, exec};
use anyhow::{Context, Result, ensure};
use cpio::newc;
use glenda_module::product::{Personality, Root};
use std::{collections::BTreeMap, fs, io::Write, path::Path, process::Command};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Boot {
    #[default]
    Native,
    Vm1,
    XnuVm,
    XnuHosted,
}

impl Boot {
    pub fn personality(self) -> Personality {
        match self {
            Self::Native => Personality::Native,
            Self::Vm1 => Personality::Vm1,
            Self::XnuVm => Personality::XnuVm,
            Self::XnuHosted => Personality::XnuHosted,
        }
    }
}

pub struct Startup {
    pub boot: Boot,
    pub bytes: Vec<u8>,
    pub vm: Vec<(Vec<u8>,Vec<u8>)>,
}

pub fn validate(plan: &Plan, opts: &ImageOptions) -> Result<()> {
    ensure!(plan.config.product.kind == Kind::System, "image requires a system product");
    if let Some(dir)=&opts.persona_fabric {
        ensure!(dir.is_dir() && opts.rootfs.is_none() && plan.config.modules.contains_key("linux-persona"),
            "--persona-fabric needs an independent directory and Linux Persona preset");
    }
    if let Some(dir) = &opts.rootfs {
        ensure!(dir.is_dir() || (dir.is_file() && opts.boot.unwrap_or_default()==Boot::Native), "missing rootfs directory or native archive {}",dir.display());
        ensure!(plan.config.modules.is_empty(),
            "--rootfs requires an empty bootstrap preset, use --config {}-uefi-base",plan.isa().name());
        ensure!(opts.boot.unwrap_or_default()==Boot::Native || plan.isa()==Isa::Aarch64,
            "VM1 and KHI require an AArch64 running machine");
    }
    Ok(())
}

const LIMIT: u64 = 256 << 20;

fn collect(base:&Path, dir:&Path, files:&mut BTreeMap<String,Vec<u8>>, remaining:&mut u64)->Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = path.strip_prefix(base)?.to_str().context("rootfs paths must be UTF-8")?;
        ensure!(name.len()<=4095 && name!="TRAILER!!!" && name.split('/').count()<=64,
            "invalid rootfs path {name}");
        if entry.file_type()?.is_dir() {
            collect(base,&path,files,remaining)?;
        } else {
            ensure!(entry.file_type()?.is_file(), "rootfs must contain regular files: {name}");
            *remaining=remaining.checked_sub(entry.metadata()?.len()+name.len() as u64+128)
                .context("rootfs exceeds 256 MiB")?;
            let data=fs::read(&path)?;
            ensure!(files.insert(name.to_owned(),data).is_none(),"duplicate rootfs member {name}");
        }
    }
    Ok(())
}

pub fn native(source:&Path)->Result<Vec<u8>> {
    if source.is_file() {
        ensure!(source.metadata()?.len()<=LIMIT,"native archive exceeds 256 MiB");
        let bytes=fs::read(source)?;
        validate_native(&bytes)?;
        return Ok(bytes);
    }
    archive_root(source,Boot::Native,&Isa::ALL)
}

// Keep the loader authoritative for policy syntax. Diagnose conflicts with
// the mandatory Go startup calls before compiling a native image.
fn go_profile(root: Root<'_>) -> Result<bool> {
    if !root.go_smp().map_err(anyhow::Error::msg)? {
        return Ok(false);
    }
    let grants = root.get(b"etc/glenda/grants").unwrap_or_default();
    let mut slots = 64;
    for line in grants.split(|&b| b == b'\n') {
        ensure!(
            !matches!(
                line,
                b"deny rt.threads"
                    | b"deny unix.process"
                    | b"deny unix.wait"
                    | b"bind unix.process.identity"
            ),
            "Go SMP requires Threads, Process and Wait, incompatible grant: {}",
            String::from_utf8_lossy(line)
        );
        if let Some(limit) = line
            .strip_prefix(b"thread-limit ")
            .and_then(|s| std::str::from_utf8(s).ok())
            .and_then(|s| s.parse::<u32>().ok())
        {
            ensure!(
                limit >= 2,
                "Go SMP requires at least two thread slots for m0 and sysmon"
            );
            slots = limit;
        }
    }

    // launch::block prepends the supervisor's GLENDA_NCPU to the environment.
    let argv = root.get(b"etc/glenda/argv").unwrap_or(b"/init\0");
    let env = root.get(b"etc/glenda/env").unwrap_or_default();
    ensure!(
        argv.ends_with(&[0]) && (env.is_empty() || env.ends_with(&[0])),
        "Go SMP argv and environment must be NUL-terminated"
    );
    ensure!(
        argv.iter().chain(env).filter(|&&b| b == 0).count() < 256,
        "Go SMP requires one of the 256 GNA1 argument/environment slots for GLENDA_NCPU"
    );
    let mut max_procs = None;
    for field in env.split(|&b| b == 0) {
        ensure!(
            !field.starts_with(b"GLENDA_NCPU="),
            "GLENDA_NCPU is supplied by the Go SMP supervisor, remove it from etc/glenda/env"
        );
        if let Some(value) = field.strip_prefix(b"GOMAXPROCS=") {
            max_procs = std::str::from_utf8(value)
                .ok()
                .and_then(|s| s.parse::<u32>().ok());
        }
    }
    // Ps are not Ms. The program may never use its entire P budget, and
    // locked or blocked goroutines may also require Ms beyond that budget.
    if slots < 64 || max_procs.is_some_and(|n| n >= slots) {
        eprintln!(
            "warning: Go SMP has {slots} thread slots including sysmon. Locked and blocked threads may need additional slots."
        );
    }
    Ok(true)
}

fn validate_native(data:&[u8])->Result<()> {
    let root=Root::parse(data).map_err(anyhow::Error::msg)?;
    root.get(b"init").map_err(anyhow::Error::msg)?;
    let go_smp=go_profile(root)?;
    use glenda_module::assembly::fabric;
    fabric::Profile::read(root).map_err(anyhow::Error::msg)?;
    root.visit(|name,file|{
        if name==fabric::MEMORY {return Ok(());}
        if file.starts_with(b"\x7fELF") {return Err("thin ELF forbidden in the shared root");}
        if name==b"init" || file.starts_with(&[0xfa,0x70,0x0e,0x1f]) {
            if file.get(6)!=Some(&4) {return Err("shared root requires four slices");}
            let mut common=None;
            for isa in Isa::ALL {
                let slice=glenda_module::select_elf(file,isa.machine(),true)?;
                let image=glenda_module::program::Program::parse(slice,isa.machine(),0x400000)?;
                if go_smp && name==b"init" {image.static_go_thread(slice)?;}
                if common.is_some_and(|p|p!=image.interpreter) {return Err("inconsistent interpreter paths");}
                common=Some(image.interpreter);
                if let Some(path)=image.interpreter {
                    let loader=root.get(path)?;
                    glenda_module::select_elf(loader,isa.machine(),false)?;
                }
            }
        }
        Ok(())
    }).map_err(anyhow::Error::msg)
}

fn archive_root(source:&Path, boot:Boot, isas:&[Isa])->Result<Vec<u8>> {
    let mut inputs=BTreeMap::new();
    let mut remaining=LIMIT;
    collect(source,source,&mut inputs,&mut remaining)?;
    let mut files=BTreeMap::new();
    let mut elf=BTreeMap::<String,BTreeMap<Isa,Vec<u8>>>::new();
    for (path,bytes) in inputs {
        if boot==Boot::Native {
            if let Some((arch,name))=path.split_once('/')
                && let Some(isa)=Isa::ALL.into_iter().find(|i| i.name()==arch)
            {
                if isas.contains(&isa) {
                    ensure!(elf.entry(name.to_owned()).or_default().insert(isa,bytes).is_none(),"duplicate {path}");
                }
                continue;
            }
            if bytes.starts_with(b"\x7fELF") {
                ensure!(isas.len()==1,"{path} needs a FatELF or one file per ISA");
                ensure!(elf.entry(path.clone()).or_default().insert(isas[0],bytes).is_none(),"duplicate {path}");
                continue;
            }
        }
        files.insert(path,bytes);
    }
    for (path,slices) in elf {
        ensure!(slices.len()==isas.len(), "missing native slices for {path}");
        ensure!(files.insert(path.clone(),archive::wrap_user(&slices)?).is_none(),"duplicate rootfs path {path}");
    }
    let mut output=Vec::new();
    for (i,(name,bytes)) in files.into_iter().enumerate() {
        let fat=boot==Boot::Native && name.as_bytes()!=glenda_module::assembly::fabric::MEMORY && bytes.starts_with(&[0xfa,0x70,0x0e,0x1f]);
        if fat {
            ensure!(bytes.get(6)==Some(&(isas.len() as u8)), "wrong native slice count for {name}");
            for isa in isas {
                glenda_module::select_elf(&bytes,isa.machine(),true).map_err(anyhow::Error::msg)
                    .with_context(||format!("invalid {name} for {}",isa.name()))?;
            }
        }
        let mut writer=newc::Builder::new(&name).ino(u32::try_from(i+1)?)
            .mode(if fat {0o100555} else {0o100444}).nlink(1)
            .write(&mut output,u32::try_from(bytes.len())?);
        writer.write_all(&bytes)?;
        writer.finish()?;
    }
    newc::trailer(&mut output)?;
    let root=Root::parse(&output).map_err(anyhow::Error::msg)?;
    let required:&[&str] = match boot {
        Boot::Native=>&["init"],
        Boot::Vm1=>&["Image","initramfs.cpio"],
        Boot::XnuVm=>&["xnu.khp"],
        Boot::XnuHosted=>&["hosted.khp"],
    };
    for name in required {
        let file=root.get(name.as_bytes()).map_err(anyhow::Error::msg)
            .with_context(||format!("rootfs requires /{name}"))?;
        ensure!(!file.is_empty(),"empty /{name}");
        if boot==Boot::Native {
            for isa in isas {
                glenda_module::select_elf(file,isa.machine(),true).map_err(anyhow::Error::msg)
                    .with_context(||format!("invalid /init for {}",isa.name()))?;
            }
        }
    }
    if boot==Boot::Native {validate_native(&output)?;}
    Ok(output)
}

pub fn prepare(opts:&ImageOptions) ->Result<Option<Startup>> {
    let Some(dir)=opts.rootfs.as_ref() else {return Ok(None)};
    let boot=opts.boot.unwrap_or_default();
    // A development slice never thins or rewrites a shared user root.
    let bytes=if boot==Boot::Native {native(dir)?} else {archive_root(dir,boot,&Isa::ALL)?};
    Ok(Some(Startup{boot,bytes,vm:vec![]}))
}

impl Startup {
    pub fn providers(&self)->Result<&'static [&'static str]>{
        if self.boot!=Boot::Native {return Ok(&[]);}
        let root=Root::parse(&self.bytes).map_err(anyhow::Error::msg)?;
        match root.get(b"etc/glenda/services") {
            Ok(b"unix-v1\n")=>Ok(&glenda_module::product::UNIX_PROVIDERS),
            Ok(b"cluster-v1\n") if root.get(b"etc/glenda/runtime")==Ok(b"go-v1\n")
                || root.go_smp().map_err(anyhow::Error::msg)? =>
                Ok(&glenda_module::product::CLUSTER_PROVIDERS),
            Err(_)=>Ok(&[]),
            _=>anyhow::bail!("unknown native provider profile"),
        }
    }
}

pub fn compile(builds:&mut [(&Plan,Artifacts)],startup:&mut Startup,revision:Option<&str>)->Result<()> {
    let boot=startup.boot;
    let mut managers=BTreeMap::new();
    let mut contract=None;
    let mut snapshot=None;
    let user=Root::parse(&startup.bytes).map_err(anyhow::Error::msg)?.get(b"etc/glenda/chimera.mode")==Ok(b"user\n");
    let mode=if user {"user"} else {"kernel"};
    let role=boot.personality().service().context("startup service")?;
    let source=if boot==Boot::Native {"services/executive/execution/guest"}
        else {"services/virtualization/chimera/guest"};
    for (p,artifact) in builds.iter_mut() {
        let path=p.output("cargo").join("modules").join(format!("{role}.elf"));
        exec(Command::new("bash").current_dir(&p.root)
            .env("GLENDA_LLGO_REV", revision.context("missing LLGo revision")?)
            .arg("tools/llgo/build.sh").arg(p.isa().name()).arg(&path).arg(source))?;
        if boot!=Boot::Native {
            let manager=path.with_file_name(format!("chimera-{mode}.elf"));
            let (abi,snap)=p.chimera_contract(if user {crate::config::Mode::User} else {crate::config::Mode::Kernel})?;
            let abi_path=manager.with_extension("abi");
            fs::write(&abi_path,&abi)?;
            ensure!(contract.as_ref().is_none_or(|v|v==&abi),"Chimera contract mismatch");
            contract=Some(abi);
            snapshot=Some(snap);
            exec(Command::new("bash").current_dir(&p.root)
                .env("GLENDA_LLGO_REV",revision.context("missing LLGo revision")?)
                .arg("tools/llgo/chimera/build.sh").arg(p.isa().name()).arg(&manager)
                .arg(&abi_path).arg(mode))?;
            ensure!(managers.insert(p.isa(),fs::read(manager)?).is_none(),"duplicate management slice");
        }
        let image=fs::read(path)?;
        let mut scratch=vec![0u8;glenda_module::MAX_IMAGE as usize];
        glenda_module::materialize(&image,p.isa().machine(),0x1000_0000,&mut scratch)
            .map_err(anyhow::Error::msg)?;
        ensure!(artifact.modules.insert(role.into(),image).is_none(),"duplicate startup service");
    }
    if !managers.is_empty() {
        let abi=contract.context("missing manager contract")?;
        let c=glenda_module::assembly::Contract::parse(&abi).map_err(anyhow::Error::msg)?;
        let fat=archive::container(&managers)?;
        glenda_module::assembly::chimera::inspect(c,&fat,(managers.len()==1).then_some(183),183,None).map_err(anyhow::Error::msg)?;
        let idl=snapshot.context("missing manager snapshot")?;
        let workers=builds[0].0.catalog.snapshot_bytes("glenda.execution.hosted@1.0.0")?;
        chimera::Package{mode,revision:revision.context("LLGo revision")?,fat:&fat,abi:&abi,
            snapshot:&idl,workers:&workers,slices:&managers}.publish(&builds[0].0.root)?;
        let mut bridge=BTreeMap::new();
        for (p,a) in builds.iter(){
            bridge.insert(p.isa(),a.modules[role].clone());
        }
        let bridge=archive::wrap(&bridge)?;
        startup.bytes=management_root(&startup.bytes,&bridge,&idl,&workers)?;
        for name in ["execution","memory","partition"]{
            let abi=builds[0].0.vm_contract(name)?;
            let mut slices=BTreeMap::new();
            for (p,_) in builds.iter(){
                let path=p.output("cargo").join("modules").join(format!("vm-{name}.elf"));
                let abi_path=path.with_extension("abi");
                fs::write(&abi_path,&abi)?;
                let mut cmd=Command::new("bash");
                cmd.current_dir(&p.root).env("GLENDA_LLGO_REV",revision.context("LLGo revision")?);
                if name=="partition"{
                    cmd.arg("tools/llgo/chimera/build.sh").arg(p.isa().name()).arg(&path).arg(&abi_path).arg("kernel").arg(name);
                }else{
                    cmd.arg("tools/llgo/rescue/build.sh").arg(p.isa().name()).arg(&path).arg(name).arg(&abi_path);
                    if name=="execution" {cmd.arg("workers");}
                }
                exec(&mut cmd)?;
                slices.insert(p.isa(),fs::read(path)?);
            }
            startup.vm.push((abi,archive::container(&slices)?));
        }
        startup.vm.push((abi,fat));
    }
    Ok(())
}

// Only the build can install management code. Preserve the already captured
// bytes of every approved input, even if files changed during compilation.
fn management_root(snapshot:&[u8], bridge:&[u8],idl:&[u8],workers:&[u8])->Result<Vec<u8>> {
    let root=Root::parse(snapshot).map_err(anyhow::Error::msg)?;
    let mut files=BTreeMap::new();
    root.visit(|name,data|{
        let name=std::str::from_utf8(name).map_err(|_|"rootfs path")?;
        if matches!(name,"etc/glenda/chimera.monitor"|"etc/glenda/chimera.manager"|"etc/glenda/chimera.abi"|"etc/glenda/chimera.snapshot"|"etc/glenda/workers.snapshot") {return Err("reserved Chimera executable");}
        if name=="etc/glenda/chimera.mode" && !matches!(data,b"user\n"|b"kernel\n") {
            return Err("invalid Chimera placement");
        }
        files.insert(name,data);
        Ok(())
    }).map_err(anyhow::Error::msg)?;
    files.insert("etc/glenda/chimera.monitor",bridge);
    files.insert("etc/glenda/chimera.snapshot",idl);
    files.insert("etc/glenda/workers.snapshot",workers);
    let mut out=Vec::new();
    for (i,(name,data)) in files.into_iter().enumerate() {
        let mut entry=newc::Builder::new(name).ino(u32::try_from(i+1)?).mode(0o100444)
            .nlink(1).write(&mut out,u32::try_from(data.len())?);
        entry.write_all(data)?;
        entry.finish()?;
    }
    newc::trailer(&mut out)?;
    ensure!(out.len() as u64<=LIMIT,"management root exceeds 256 MiB");
    Root::parse(&out).map_err(anyhow::Error::msg)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    // VM1 only supplies a generic newc writer for these profile fixtures.
    // No native binary or actual VM boot is needed.
    fn profile_tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for member in ["Image", "initramfs.cpio"] {
            fs::write(dir.path().join(member), member).unwrap();
        }
        fs::create_dir_all(dir.path().join("etc/glenda")).unwrap();
        dir
    }

    #[test]
    fn go_startup_resources() {
        let dir = profile_tree();
        let config = dir.path().join("etc/glenda");
        let check = |grants: &[u8], env: &[u8]| {
            fs::write(config.join("grants"), grants).unwrap();
            fs::write(config.join("env"), env).unwrap();
            let bytes = archive_root(dir.path(), Boot::Vm1, &[Isa::Aarch64]).unwrap();
            go_profile(Root::parse(&bytes).unwrap())
        };
        fs::write(config.join("runtime"), b"go-v1\n").unwrap();
        assert!(!check(b"thread-limit 1\n", b"GLENDA_NCPU=custom\0").unwrap());
        for (runtime, services) in [
            ("go-smp-v1\n", "unix-v1\n"),
            ("go-cluster-smp-v1\n", "cluster-v1\n"),
        ] {
            fs::write(config.join("runtime"), runtime).unwrap();
            fs::write(config.join("services"), services).unwrap();
            if services == "cluster-v1\n" {
                fs::write(config.join("node"), [1]).unwrap();
                fs::write(config.join("node.json"), b"{}").unwrap();
            }
            for line in [
                "deny rt.threads",
                "deny unix.process",
                "deny unix.wait",
                "bind unix.process.identity",
                "thread-limit 1",
            ] {
                assert!(check(format!("deny unix.files\n{line}\n").as_bytes(), b"").is_err());
            }
            assert!(check(b"thread-limit 2\n", b"GOMAXPROCS=256\0").unwrap());
            assert!(check(b"thread-limit 10\n", b"X=GLENDA_NCPU=7\0GLENDA_NCPU_X=x\0").unwrap());
            assert!(check(b"thread-limit 64\n", b"A=1\0GLENDA_NCPU=2\0").is_err());
            assert!(check(b"thread-limit 64\n", b"GOMAXPROCS=1").is_err());
            for n in [254, 255] {
                let env = (0..n).map(|i| format!("V{i}=1\0")).collect::<String>();
                assert_eq!(
                    check(b"thread-limit 64\n", env.as_bytes()).is_ok(),
                    n == 254
                );
            }
        }
    }

    #[test]
    fn standalone_go_requires_unix_providers_and_no_managed_handoff() {
        let dir = profile_tree();
        let path = dir.path();
        let config = path.join("etc/glenda");
        let selected = || {
            let bytes = archive_root(path, Boot::Vm1, &[Isa::Aarch64]).unwrap();
            Root::parse(&bytes).unwrap().go_smp()
        };
        fs::write(config.join("runtime"), b"go-v1\n").unwrap();
        assert_eq!(selected(), Ok(false));
        fs::write(config.join("runtime"), b"go-smp-v1\n").unwrap();
        assert!(selected().is_err());
        fs::write(config.join("services"), b"cluster-v1\n").unwrap();
        assert!(selected().is_err());
        fs::write(config.join("services"), b"unix-v1\n").unwrap();
        assert_eq!(selected(), Ok(true));
        for name in ["application", "fabric.bin", "web-move"] {
            fs::write(config.join(name), b"reserved").unwrap();
            assert!(selected().is_err());
            fs::remove_file(config.join(name)).unwrap();
        }
    }
    #[test]
    fn cluster_go_requires_the_signed_node_and_no_fabric() {
        let dir = profile_tree();
        let path = dir.path();
        let config = path.join("etc/glenda");
        let selected = || {
            let bytes = archive_root(path, Boot::Vm1, &[Isa::Aarch64]).unwrap();
            Root::parse(&bytes).unwrap().go_smp()
        };
        fs::write(config.join("runtime"), b"go-cluster-smp-v1\n").unwrap();
        fs::write(config.join("services"), b"cluster-v1\n").unwrap();
        assert!(selected().is_err());
        fs::write(config.join("node.json"), b"{}").unwrap();
        for id in 1..=3 {
            fs::write(config.join("node"), [id]).unwrap();
            assert_eq!(selected(), Ok(true));
        }
        for name in ["application", "web-move", "fabric.bin", "worker.rx", "persona.map"] {
            fs::write(config.join(name), b"reserved").unwrap();
            assert!(selected().is_err());
            fs::remove_file(config.join(name)).unwrap();
        }
        fs::write(config.join("services"), b"unix-v1\n").unwrap();
        assert!(selected().is_err());
    }
    #[test]
    fn standard_newc_with_stable_names_and_no_external_links() {
        let tmp=tempfile::tempdir().unwrap();
        let path=tmp.path();
        for name in ["initramfs.cpio","Image"] { fs::write(path.join(name),name.as_bytes()).unwrap(); }
        let bytes=archive_root(path,Boot::Vm1,&[Isa::Aarch64]).unwrap();
        assert_eq!(Root::parse(&bytes).unwrap().get(b"/Image").unwrap(),b"Image");
        assert_eq!(bytes,archive_root(path,Boot::Vm1,&[Isa::Aarch64]).unwrap());
        assert!(archive_root(path,Boot::Native,&[Isa::Aarch64]).is_err());
        std::os::unix::fs::symlink("Image",path.join("sym")).unwrap();
        assert!(archive_root(path,Boot::Vm1,&[Isa::Aarch64]).is_err());
    }
}

/// Independent signed control files. No entries from the writable ext4
/// volume participate in approval or PCI discovery.
pub fn persona_fabric(source: &Path) -> Result<Vec<u8>> {
    use glenda_module::assembly::fabric;
    let mut inputs = BTreeMap::new();
    let mut remaining = 4 << 20;
    collect(source, source, &mut inputs, &mut remaining)?;
    let mut output = Vec::new();
    for (i, (path, data)) in inputs.into_iter().enumerate() {
        ensure!([fabric::PATH, fabric::ABI, fabric::MEMORY, fabric::PERSONA_MAP, fabric::WORKER_TEXT].contains(&path.as_bytes()),
            "unexpected Linux fabric control file {path}");
        let mut writer = newc::Builder::new(&path)
            .ino(u32::try_from(i+1)?).mode(0o100444).nlink(1)
            .write(&mut output, u32::try_from(data.len())?);
        writer.write_all(&data)?;
        writer.finish()?;
    }
    newc::trailer(&mut output)?;
    let root=Root::parse(&output).map_err(anyhow::Error::msg)?;
    let profile=fabric::Profile::read(root).map_err(anyhow::Error::msg)?.context("missing GFQ1")?;
    ensure!(profile.app.is_some(),"Linux fabric needs an application grant");
    fabric::FilePermit::read(root).map_err(anyhow::Error::msg)?;
    if let Ok(rx)=root.get(fabric::WORKER_TEXT){ensure!(rx.len()==4096,"worker text page");}
    Ok(output)
}
