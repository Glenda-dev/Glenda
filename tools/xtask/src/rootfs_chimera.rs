//! Publish only validated, complete mode packages. An image built with
//! --dev-slice must never displace an existing four-ISA distribution.
use crate::{config::Isa, digest};
use anyhow::{Result, ensure};
use std::{collections::BTreeMap, fs, path::Path};

pub(super) struct Package<'a> {
    pub mode: &'a str,
    pub revision: &'a str,
    pub fat: &'a [u8],
    pub abi: &'a [u8],
    pub snapshot: &'a [u8],
    pub workers: &'a [u8],
    pub slices: &'a BTreeMap<Isa, Vec<u8>>,
}

impl Package<'_> {
    pub fn publish(self, root: &Path) -> Result<()> {
        if self.slices.len() == 1 {
            return Ok(());
        }
        ensure!(self.slices.len() == 4, "incomplete Chimera distribution");
        let parent = root.join("target/dist/chimera/1.0.0");
        fs::create_dir_all(&parent)?;
        let stage = tempfile::tempdir_in(&parent)?;
        let dir = stage.path();
        fs::write(dir.join("module.fatelf"), self.fat)?;
        fs::write(dir.join("module.abi"), self.abi)?;
        fs::write(dir.join("glenda.chimera@1.0.0.json"), self.snapshot)?;
        fs::write(dir.join("glenda.execution.hosted@1.0.0.json"), self.workers)?;
        fs::create_dir(dir.join("symbols"))?;
        let mut records = Vec::new();
        for (isa, data) in self.slices {
            let symbols = format!("symbols/{}.elf", isa.name());
            fs::write(dir.join(&symbols), data)?;
            records.push(serde_json::json!({"machine":isa.machine(),"target":isa,"symbols":symbols,"sha256":digest(data),"bytes":data.len()}));
        }
        let kind = if self.mode == "kernel" {
            "ET_REL"
        } else {
            "ET_DYN"
        };
        let record = serde_json::json!({
            "name":"chimera","version":"1.0.0","mode":self.mode,"abi":1,
            "sha256":digest(self.fat),"contract_sha256":digest(self.abi),
            "snapshot_sha256":digest(self.snapshot),"workers_sha256":digest(self.workers),
            "slice":records,
            "tools":{"llgo_dev": self.revision},"entry":"glenda_boot","elf_type":kind,
        });
        fs::write(dir.join("package.toml"), toml::to_string_pretty(&record)?)?;
        fs::write(
            dir.join("checks.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "checks":["ELF64-LE",kind,"W^X","GMA1","GMD1","GMM1","GLC1","fatelf-readback"],
                "scope":"module","slices":records,
            }))?,
        )?;
        let dest = parent.join(self.mode);
        if dest.exists() {
            ensure!(
                dest.is_dir() && !dest.is_symlink(),
                "invalid Chimera package directory"
            );
            rustix::fs::renameat_with(
                rustix::fs::CWD,
                dir,
                rustix::fs::CWD,
                &dest,
                rustix::fs::RenameFlags::EXCHANGE,
            )?;
        } else {
            fs::rename(dir, &dest)?;
        }
        Ok(())
    }
}
