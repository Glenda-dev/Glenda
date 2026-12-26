//! Explicitly authorized AArch64 VM product. GMI1 binds all four modules.
//! The detached approval additionally covers the immutable machine root.
use super::*;
use crate::product::Personality;
use ed25519_dalek::{Signature, VerifyingKey};

pub const FILES: [&str; 4] = [
    "m0000002.fat",
    "m0000003.fat",
    "m0000004.fat",
    "m0000005.fat",
];
pub const NAMES: [&str; 4] = ["execution", "memory", "partition", "chimera"];
pub const ROOT: &[u8] = b"etc/glenda/chimera.monitor";

pub fn candidate(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GMI1") && bytes.get(16..20) == Some(&4u32.to_le_bytes())
}
pub fn parse(bytes: &[u8]) -> Result<Index<'_>> {
    check(bytes.len() <= 8192, "oversize virtual machine product")?;
    let index = Index::parse(bytes)?;
    index.verify_order(&[1, 2, 3, 4])?;
    check(
        index.modules().len() == 4
            && index.links().eq([Link {
                consumer: 4,
                input: 0,
                provider: 3,
                output: 1,
            },Link { consumer:4,input:1,provider:1,output:1 }]),
        "virtual machine binding set",
    )?;
    for (i, m) in index.modules().enumerate() {
        let c = m.contract;
        let n = i as u32 + 1;
        let instance = index.instance(n)?;
        let plan = if i == 3 { instance.plan } else { u64::from(n) };
        check(
            m.id == n + 1
                && c.name == NAMES[i]
                && c.kind == 2
                && c.machines().eq([62, 183, 243, 258])
                && (i == 3 || c.mode == 2 && c.imports().len() == 0)
                && instance
                    == Instance {
                        number: n,
                        id: m.id,
                        role: if i < 2 { n as u16 } else { 0 },
                        flags: if i < 2 { 3 } else { 0 },
                        threads: 1,
                        plan,
                    },
            "virtual machine role or package",
        )?;
    }
    personality(&index)?;
    Ok(index)
}
pub fn personality(index: &Index<'_>) -> Result<Personality> {
    match index.instance(4)?.plan {
        11 => Ok(Personality::Vm1),
        12 => Ok(Personality::XnuVm),
        13 => Ok(Personality::XnuHosted),
        _ => Err("virtual machine plan"),
    }
}

pub fn message(index: &Index<'_>, root: &Hash) -> [u8; 96] {
    let mut out = [0; 96];
    let tag = b"Glenda/GMI1/chimera/v1";
    out[..tag.len()].copy_from_slice(tag);
    out[24..26].copy_from_slice(&183u16.to_le_bytes());
    out[32..64].copy_from_slice(&index.digest());
    out[64..].copy_from_slice(root);
    out
}
pub fn verify<'a>(
    bytes: &'a [u8],
    approval: &[u8],
    machine: u16,
    public: &str,
) -> Result<Index<'a>> {
    let index = parse(bytes)?;
    check(
        machine == 183 && approval.len() == 96,
        "virtual machine approval shape",
    )?;
    let mut key = [0; 32];
    hex::decode_to_slice(public, &mut key).map_err(|_| "missing machine authority")?;
    let key = VerifyingKey::from_bytes(&key).map_err(|_| "invalid machine authority")?;
    let sig = Signature::from_slice(&approval[32..]).map_err(|_| "machine approval signature")?;
    let root = approval[..32].try_into().map_err(|_| "machine root")?;
    key.verify_strict(&message(&index, root), &sig)
        .map_err(|_| "unapproved virtual machine product")?;
    Ok(index)
}
pub fn root<'a>(bytes: &'a [u8], approval: &[u8]) -> Result<crate::product::Root<'a>> {
    check(
        approval.len() == 96 && approval[..32] == hash(bytes),
        "machine root digest",
    )?;
    crate::product::Root::parse(bytes)
}
pub fn delivery(index: &Index<'_>, id: u32, bytes: &[u8]) -> Result<()> {
    let m = index.module(id)?;
    check(
        m.size == bytes.len() as u64 && m.file == hash(bytes),
        "machine module digest",
    )?;
    if id <= 3 {
        rescue::select(index, id, bytes, 183)?;
    } else {
        inspect(
            m.contract,
            bytes,
            index.development().then_some(183),
            183,
            None,
        )?;
    }
    Ok(())
}
