//! Distribute the audited boot-leaf ABI only. Each directory is staged with
//! its own declarations, complete target set and exact unstripped symbols.
use crate::{
    archive, build,
    config::{Isa, Kind, Mode, Plan, Profile},
    digest, stage,
};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, fs, process::Command};

fn version(tool: &str) -> Result<String> {
    let out = Command::new(tool).arg("--version").output()?;
    ensure!(out.status.success(), "version of {tool}");
    Ok(String::from_utf8(out.stdout)?
        .lines()
        .next()
        .context("tool version")?
        .to_owned())
}

pub fn publish(mut plan: Plan, mode: Option<Mode>, offline: bool) -> Result<()> {
    ensure!(!plan.native.is_empty(), "no packages in this product");
    for (name, m) in &plan.native {
        ensure!(
            mode.is_none_or(|selected| m.modes.contains(&selected)),
            "{name} has no {mode:?} artifact"
        );
        ensure!(
            m.modes == [Mode::Kernel]
                && m.targets.iter().all(|isa| matches!(
                    isa,
                    Isa::Riscv64 | Isa::Aarch64 | Isa::X86_64 | Isa::Loongarch64
                )),
            "{name} has unsupported targets or modes"
        );
    }
    plan.config.product.kind = Kind::Modules;
    plan.config.product.profile = Profile::Release;
    let rev = stage(3, build::resolve(&plan, offline))?;
    let mut all = BTreeMap::<String, BTreeMap<Isa, Vec<u8>>>::new();
    let selected = plan.config.modules.clone();
    for isa in [Isa::Aarch64, Isa::Riscv64, Isa::X86_64, Isa::Loongarch64] {
        plan.config.product.targets = [isa];
        plan.config.modules = selected.clone();
        plan.config
            .modules
            .retain(|name, _| plan.native[name].targets.contains(&isa));
        if plan.config.modules.is_empty() {
            continue;
        }
        stage(3, build::check(&plan))?;
        let output = stage(4, build::compile(&plan, offline, rev.as_deref()))?;
        for (name, bytes) in output.modules {
            all.entry(name).or_default().insert(isa, bytes);
        }
    }
    let mut pending = Vec::new();
    for (name, slices) in all {
        let module = &plan.native[&name];
        ensure!(slices.len() == module.targets.len(), "incomplete {name}");
        let directory = plan
            .root
            .join("target/dist")
            .join(&name)
            .join(module.version.to_string());
        fs::create_dir_all(&directory)?;
        let stage = tempfile::tempdir_in(&directory)?;
        let dir = stage.path();
        let fat = archive::wrap(&slices)?;
        fs::write(dir.join("module.fatelf"), &fat)?;
        fs::create_dir(dir.join("symbols"))?;
        let mut records = Vec::new();
        for (isa, data) in &slices {
            let symbols = format!("symbols/{}.elf", isa.name());
            fs::write(dir.join(&symbols), data)?;
            records.push(serde_json::json!({"machine":isa.machine(),"target":isa,"symbols":symbols,"sha256":digest(data),"bytes":data.len()}));
        }
        let declaration: toml::Value =
            toml::from_str(&fs::read_to_string(module.path.join("Glenda.toml"))?)?;
        let mut tools = serde_json::json!({"clang":version("clang")?,"lld":version("ld.lld")?});
        if module.language == "go" {
            tools["llgo_dev"] = rev.clone().context("missing compiler identity")?.into();
        }
        let record = serde_json::json!({
            "format":"glenda-boot-leaf-v1", "mode":"kernel", "abi":1, "revision":7,
            "profile":"release", "sha256":digest(&fat), "manifest":declaration,
            "slice":records, "tools":tools, "entry":"glenda_entry", "imports":[],
        });
        fs::write(dir.join("package.toml"), toml::to_string_pretty(&record)?)?;
        fs::write(
            dir.join("checks.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "checks":["ELF64-LE","ET_DYN","W^X","static-imports","entry","fatelf-readback"],
                "scope":"boot-leaf","slices":records,
            }))?,
        )?;
        pending.push((stage, directory.join("kernel")));
    }
    for (stage, dest) in pending {
        if dest.exists() {
            ensure!(
                dest.is_dir() && !dest.is_symlink(),
                "invalid delivery directory"
            );
            rustix::fs::renameat_with(
                rustix::fs::CWD,
                stage.path(),
                rustix::fs::CWD,
                &dest,
                rustix::fs::RenameFlags::EXCHANGE,
            )?;
        } else {
            fs::rename(stage.path(), &dest)?;
        }
        println!("Boot leaf package {}", dest.display());
    }
    Ok(())
}
