//! Local development authority. Its public half is the only approval input
//! to the kernel build. Private material never goes in a target image.
use anyhow::{Context, Result, ensure};
use ed25519_dalek::{Signer, SigningKey};
use std::{fs, io::Write, os::unix::fs::PermissionsExt, path::Path};

pub fn key(root: &Path) -> Result<SigningKey> {
    let dir = root.join("target/host/keys");
    let seed = dir.join("module.seed");
    fs::create_dir_all(&dir)?;
    if !seed.try_exists()? {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("module authority RNG: {e}"))?;
        let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        if let Err(error) = temp.persist_noclobber(&seed)
            && error.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(error.into());
        }
    }
    let meta = seed.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.permissions().mode() & 0o077 == 0 && meta.len() == 32,
        "invalid local module authority {}",
        seed.display()
    );
    let data = fs::read(&seed)?;
    Ok(SigningKey::from_bytes(
        data.as_slice().try_into().context("invalid key length")?,
    ))
}

pub fn seal(
    key: &SigningKey,
    kernel: &str,
    modules: &[serde_json::Value],
    bindings: Option<&glenda_module::resident::Policy<'_>>,
) -> Result<String> {
    let hashes = glenda_module::NAMES.map(|name| {
        modules
            .iter()
            .find(|m| m["name"] == name)
            .and_then(|m| m["sha256"].as_str())
    });
    let message = glenda_module::message(kernel, hashes, bindings).map_err(anyhow::Error::msg)?;
    Ok(hex::encode(key.sign(&message).to_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glenda_module::Approval;
    use serde_json::json;

    #[test]
    fn signed_resident_catalog_covers_resolved_idl_authority() {
        use crate::config::Plan;
        use glenda_module::resident::LINKS;

        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let plan = Plan::load(root, root.join("config/aarch64-alpine.toml")).unwrap();
        let other = Plan::load(root, root.join("config/riscv64-alpine.toml")).unwrap();
        let descriptor = serde_json::to_vec_pretty(&plan.connections).unwrap();
        assert_eq!(
            descriptor,
            serde_json::to_vec_pretty(&other.connections).unwrap()
        );
        let digest = crate::digest(&descriptor);
        let bindings = plan.resident_bindings(&digest).unwrap().unwrap();
        assert_eq!(bindings.routes.len(), LINKS.len());
        let signing = SigningKey::from_bytes(&[0x17; 32]);
        let public = hex::encode(signing.verifying_key().as_bytes());
        let kernel = crate::digest(b"kernel");
        let modules = glenda_module::NAMES
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let id = i + 2;
                json!({"file": format!("m{id:07}.fat"), "name": name, "id": id,
                "mode":"kernel", "sha256":crate::digest(name.as_bytes())})
            })
            .collect::<Vec<_>>();
        let complete = modules.len();
        let signature = seal(&signing, &kernel, &modules, Some(&bindings)).unwrap();
        let catalog = json!({"version":1, "abi":1, "revision":7, "kernel":"kernel.fatelf",
            "modules":modules, "sha256":kernel, "approval":signature, "bindings":bindings});
        let valid = serde_json::to_vec(&catalog).unwrap();
        assert_eq!(
            Approval::verify(&valid, complete, &public)
                .unwrap()
                .policy()
                .unwrap()
                .routes,
            bindings.routes
        );
        for (path, value) in [
            ("/bindings", json!(null)),
            ("/bindings/catalog", json!("00".repeat(32))),
            ("/bindings/routes/0/0", json!(9)),
            ("/bindings/routes/0/1", json!(2)),
            ("/bindings/routes/0/2", json!(bindings.routes[0][2] ^ 2)),
            ("/bindings/routes/1/2", json!(0x7e)),
        ] {
            let mut changed = catalog.clone();
            *changed.pointer_mut(path).unwrap() = value;
            let data = serde_json::to_vec(&changed).unwrap();
            assert!(
                Approval::verify(&data, complete, &public).is_err(),
                "{path}"
            );
        }
        let mut duplicate = bindings;
        duplicate.routes[3] = duplicate.routes[2];
        assert!(seal(&signing, &kernel, &modules, Some(&duplicate)).is_err());
        assert!(seal(&signing, &kernel, &modules[..complete - 1], Some(&bindings)).is_err());
    }

    #[test]
    fn catalog_is_bound_to_kernel_content_module_roles_and_local_key() {
        let root = tempfile::tempdir().unwrap();
        let signing = key(root.path()).unwrap();
        let public = hex::encode(signing.verifying_key().as_bytes());
        assert_eq!(
            signing.verifying_key(),
            key(root.path()).unwrap().verifying_key()
        );
        let first = json!({"file":"m0000002.fat","name":"execution","id":2,"mode":"kernel","sha256":crate::digest(b"one")});
        let second = json!({"file":"m0000003.fat","name":"virtio-blk","id":3,"mode":"kernel","sha256":crate::digest(b"two")});
        let modules = vec![first, second];
        let kernel = crate::digest(b"kernel");
        let signature = seal(&signing, &kernel, &modules, None).unwrap();
        let catalog = json!({"version":1,"abi":1,"revision":7,"kernel":"kernel.fatelf",
            "modules":modules,"sha256":kernel,"approval":signature});
        let bytes = serde_json::to_vec(&catalog).unwrap();
        let auth = Approval::verify(&bytes, 2, &public).unwrap();
        assert_eq!(
            auth.load(2, b"two", 183, 4096, &mut []).unwrap_err(),
            "module container digest"
        );
        assert!(Approval::verify(&bytes, 1, &public).is_err());
        let unrelated = SigningKey::from_bytes(&[0x5a; 32]);
        assert!(
            Approval::verify(
                &bytes,
                2,
                &hex::encode(unrelated.verifying_key().as_bytes())
            )
            .is_err()
        );
        for (path, bad) in [
            ("/modules/0/mode", json!("user")),
            ("/modules/1/name", json!("execution")),
            ("/modules/0/id", json!(4)),
            ("/modules/0/file", json!("other.fat")),
            ("/modules/0/sha256", json!(crate::digest(b"other"))),
            ("/sha256", json!(crate::digest(b"other kernel"))),
            ("/approval", json!("00".repeat(64))),
            ("/revision", json!(8)),
        ] {
            let mut changed = catalog.clone();
            *changed.pointer_mut(path).unwrap() = bad;
            assert!(
                Approval::verify(&serde_json::to_vec(&changed).unwrap(), 2, &public).is_err(),
                "{path}"
            );
        }
    }
}
