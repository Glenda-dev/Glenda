//! Root volumes are independent of the EFI product. A disk option can be
//! a raw file, an ISA directory or the common parent of ISA directories.
use crate::config::Isa;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

pub struct Disk {
    pub path: PathBuf,
    pub distribution: Option<String>,
    expected: Option<String>,
}

pub fn resolve(input: &Path, isa: Isa, system: bool) -> Result<Disk> {
    let name = if system { "system.ext4" } else { "base.ext4" };
    let path = if input.is_dir() {
        let arch = input.join(isa.name());
        if arch.is_dir() {
            arch.join(name)
        } else {
            input.join(name)
        }
    } else {
        input.to_owned()
    };
    ensure!(
        path.is_file(),
        "missing {} root disk {}",
        isa.name(),
        path.display()
    );
    let metadata = match path.file_name().and_then(|p| p.to_str()) {
        Some("system.ext4") => Some(("system/manifest.json", "initial_sha256")),
        Some("base.ext4") => Some(("manifest.json", "base_sha256")),
        _ => None,
    };
    let mut disk = Disk {
        path,
        distribution: None,
        expected: None,
    };
    if let Some((file, field)) = metadata {
        let manifest = disk
            .path
            .parent()
            .context("no root disk parent")?
            .join(file);
        if manifest.try_exists()? {
            let info: serde_json::Value = serde_json::from_slice(&fs::read(&manifest)?)?;
            ensure!(
                info["arch"] == isa.name() && info["machine"] == isa.machine(),
                "root disk architecture does not match {}",
                isa.name()
            );
            disk.expected = Some(
                info[field]
                    .as_str()
                    .context("missing root disk digest")?
                    .into(),
            );
            disk.distribution = info["distribution"].as_str().map(str::to_owned);
        }
    }
    Ok(disk)
}

impl Disk {
    pub fn prepared_for(&self, base: &Path, isa: Isa) -> bool {
        let Some(path) = self.path.canonicalize().ok() else {
            return false;
        };
        base.join(isa.name())
            .join("system.ext4")
            .canonicalize()
            .is_ok_and(|known| path == known)
    }

    pub fn memory_mib(&self) -> Result<u32> {
        // The resident host keeps the whole volume in one physical grant.
        // Allow for the firmware's reserved holes, especially on ARM virt.
        match fs::metadata(&self.path)?.len() {
            268_435_456 => Ok(2048),
            536_870_912 => Ok(3072),
            1_073_741_824 => Ok(4096),
            2_147_483_648 => Ok(8192),
            4_294_967_296 => Ok(10240),
            6_442_450_944 => Ok(14336),
            8_589_934_592 => Ok(16384),
            _ => anyhow::bail!(
                "unsupported root size for {} (expected 256 or 512 MiB, or 1, 2, 4, 6 or 8 GiB)",
                self.path.display()
            ),
        }
    }

    pub fn check_header(&self) -> Result<()> {
        Self::header(&mut File::open(&self.path)?).map(|_| ())
    }

    fn header(file: &mut File) -> Result<[u8; 4096]> {
        let mut first = [0; 4096];
        file.read_exact(&mut first).context("short root disk")?;
        ensure!(first[1080..1082] == [0x53, 0xef], "missing ext4 superblock");
        let blocks = u32::from_le_bytes(first[1028..1032].try_into().unwrap());
        ensure!(
            first[1048..1052] == 2_u32.to_le_bytes()
                && u64::from(blocks) * 4096 == file.metadata()?.len(),
            "expected a whole-volume ext4 filesystem with 4 KiB blocks"
        );
        Ok(first)
    }

    pub fn verify(&self, copy: &Path) -> Result<(String, String)> {
        let mut file = File::open(copy)?;
        let first = Self::header(&mut file)?;
        let mut hash = Sha256::new();
        hash.update(first);
        std::io::copy(&mut file, &mut hash)?;
        let hash = format!("{:x}", hash.finalize());
        if let Some(expected) = &self.expected {
            ensure!(
                expected == &hash,
                "damaged root volume {}",
                self.path.display()
            );
        }
        Ok((hash, crate::digest(&first)))
    }

    pub fn copy(&self, tmp: &Path) -> Result<(PathBuf, String, String)> {
        let path = tmp.join("root.ext4");
        fs::set_permissions(tmp, fs::Permissions::from_mode(0o700))?;
        // Large work disks are sparse. Preserve their holes even when the
        // disposable copy lives on a different filesystem.
        ensure!(!path.try_exists()?, "refusing to replace a root disk copy");
        crate::exec(
            Command::new("cp")
                .args(["--reflink=auto", "--sparse=always", "--"])
                .arg(&self.path)
                .arg(&path),
        )
        .with_context(|| format!("copy {}", self.path.display()))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let (hash, first) = self.verify(&path)?;
        Ok((path, hash, first))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn minimal(dir: &Path) -> PathBuf {
        let path = dir.join("system.ext4");
        let mut data = [0; 4096];
        data[1028] = 1;
        data[1048] = 2;
        data[1080..1082].copy_from_slice(&[0x53, 0xef]);
        fs::write(&path, data).unwrap();
        path
    }
    #[test]
    fn raw_isa_and_multi_volume_directory() {
        let dir = tempfile::tempdir().unwrap();
        let arch = dir.path().join("aarch64");
        fs::create_dir(&arch).unwrap();
        let path = minimal(&arch);
        for root in [dir.path(), arch.as_path(), path.as_path()] {
            let disk = resolve(root, Isa::Aarch64, true).unwrap();
            assert!(disk.prepared_for(dir.path(), Isa::Aarch64));
            assert!(!disk.prepared_for(dir.path(), Isa::Riscv64));
            assert!(disk.memory_mib().is_err());
            let temporary = tempfile::tempdir().unwrap();
            let (copy, _, _) = disk.copy(temporary.path()).unwrap();
            fs::write(&copy, b"changed").unwrap();
            assert_eq!(fs::metadata(&path).unwrap().len(), 4096);
        }
        assert!(resolve(dir.path(), Isa::Riscv64, true).is_err());
        let sidecar = arch.join("system/manifest.json");
        fs::create_dir(arch.join("system")).unwrap();
        fs::write(
            &sidecar,
            br#"{"arch":"aarch64","machine":183,"initial_sha256":"bad","distribution":"Debian"}"#,
        )
        .unwrap();
        assert!(resolve(&path, Isa::X86_64, true).is_err());
        let disk = resolve(&path, Isa::Aarch64, true).unwrap();
        assert_eq!(disk.distribution.as_deref(), Some("Debian"));
        assert!(disk.verify(&path).is_err());
    }

    #[test]
    fn sparse_resident_disks_use_the_larger_vm_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let path = minimal(dir.path());
        let disk = resolve(&path, Isa::Aarch64, true).unwrap();
        let file = File::options().write(true).open(path).unwrap();
        for (mib, ram) in [
            (256, 2048),
            (512, 3072),
            (1024, 4096),
            (2048, 8192),
            (4096, 10240),
            (6144, 14336),
            (8192, 16384),
        ] {
            file.set_len(mib << 20).unwrap();
            assert_eq!(disk.memory_mib().unwrap(), ram);
        }
    }
}
