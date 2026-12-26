use super::*;

impl Plan {
    pub fn vm_index(
        &self,
        kernel: &[u8],
        dev: bool,
        files: &[(Vec<u8>, Vec<u8>)],
        backend: u64,
    ) -> Result<Vec<u8>> {
        use glenda_module::assembly::chimera::deployment;
        let bytes = record(kernel, dev, files, backend)?;
        let index = wire(deployment::parse(&bytes))?;
        for (m, (_, file)) in index.modules().zip(files) {
            wire(deployment::delivery(&index, m.id, file))
                .with_context(|| format!("module {}", m.contract.name))?;
        }
        Ok(bytes)
    }
}
fn record(kernel: &[u8], dev: bool, files: &[(Vec<u8>, Vec<u8>)], backend: u64) -> Result<Vec<u8>> {
    ensure!(files.len() == 4 && (1..=3).contains(&backend), "VM profile");
    let mut out = Record::default();
    out.header(b"GMI1");
    for n in [dev as u32, 4, 4, 2, 0] {
        out.u32(n);
    }
    out.put(&hash(kernel));
    for (i, (abi, file)) in files.iter().enumerate() {
        out.u32(i as u32 + 2);
        out.u32(abi.len().try_into()?);
        out.u64(file.len() as u64);
        out.put(&hash(file));
        out.put(&hash(abi));
        out.put(abi);
    }
    for n in 1u32..=4 {
        out.u32(n);
        out.u32(n + 1);
        out.u16(if n <= 2 { n as u16 } else { 0 });
        out.u16(if n <= 2 { 3 } else { 0 });
        out.u32(1);
        out.u64(if n == 4 { 10 + backend } else { u64::from(n) });
    }
    for n in [4, 0, 3, 1, 4, 1, 1, 1] {
        out.u32(n);
    }
    out.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use glenda_module::assembly::chimera::deployment;

    #[test]
    fn machine_approval_binds_profile_snapshot_and_root() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let plan = Plan::load(root, root.join("config/aarch64-uefi-base.toml")).unwrap();
        let mut records = Vec::new();
        for (i, &name) in deployment::NAMES[..3].iter().enumerate() {
            records.push((plan.vm_contract(name).unwrap(), vec![i as u8; 64]));
        }
        // These are structural test records only. A payload must pass the
        // independent ELF reader before it can ever be issued for a boot.
        let key = SigningKey::from_bytes(&[23; 32]);
        let public = hex::encode(key.verifying_key().as_bytes());
        for mode in [Mode::Kernel, Mode::User] {
            let (contract, _) = plan.chimera_contract(mode).unwrap();
            records.push((contract, vec![7; 64]));
            let bytes = record(b"core", false, &records, 2).unwrap();
            let index = deployment::parse(&bytes).unwrap();
            assert!(index.verify_order(&[1, 2, 4, 3]).is_err());
            assert!(deployment::delivery(&index, 5, &records[3].1).is_err());
            let root = hash(b"tests");
            let mut sig = root.to_vec();
            sig.extend(key.sign(&deployment::message(&index, &root)).to_bytes());
            assert!(deployment::verify(&bytes, &sig, 183, &public).is_ok());
            assert!(deployment::verify(&bytes, &sig, 62, &public).is_err());
            for altered in [
                record(b"other", false, &records, 2),
                record(b"core", true, &records, 2),
                record(b"core", false, &records, 3),
            ] {
                assert!(deployment::verify(&altered.unwrap(), &sig, 183, &public).is_err());
            }
            let mut output = bytes.clone();
            let n = output.len();
            output[n - 4] = 0;
            assert!(deployment::parse(&output).is_err());
            let mut stale = sig.clone();
            stale[0] ^= 1;
            assert!(deployment::verify(&bytes, &stale, 183, &public).is_err());
            assert!(deployment::root(b"wrong root", &sig).is_err());
            records.pop();
        }
    }
}
