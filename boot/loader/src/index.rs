//! Bounded boot manifest. The digest binds the complete FatELF to the index.
//! This is an integrity check, not a firmware signature or execution grant.

use crate::{Result, image};
use arrayvec::{ArrayString, ArrayVec};
use core::fmt::Write;
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const MAX_ITEMS: usize = 128;
pub const INDEX_LIMIT: u64 = 1 << 20;
pub const INDEX_FILE: &str = "boot.index";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index<'a> {
    #[serde(skip)]
    binary: Option<([u8;32],bool)>,
    version: u32,
    abi: u32,
    revision: u32,
    #[serde(borrow)]
    pub product: Option<Product<'a>>,
    pub kernel: &'a str,
    // The first subject verifies authorization using its built-in public key.
    #[serde(rename = "approval")]
    _approval: Option<&'a str>,
    // Only the kernel authenticates and installs this bounded payload.
    #[serde(rename = "bindings", borrow)]
    _bindings: Option<Bindings<'a>>,
    sha256: &'a str,
    #[serde(borrow)]
    pub modules: ArrayVec<Module<'a>, { MAX_ITEMS - 1 }>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Product<'a> {
    dev_slice: u16,
    pub personality: &'a str,
    pub rootfs: Option<&'a str>,
    service: Option<&'a str>,
}

impl Product<'_> {
    pub fn check_root(&self, bytes: &[u8]) -> Result<()> {
        check_digest(bytes, self.rootfs.ok_or("missing rootfs")?)
    }

    pub fn needs_vhe(&self) -> bool {
        matches!(self.personality, "vm1" | "xnu-vm")
    }

    pub fn needs_ro(&self) -> bool {
        self.personality == "xnu-hosted"
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bindings<'a> {
    #[serde(rename = "catalog")]
    _catalog: &'a str,
    #[serde(rename = "routes")]
    _routes: [[u64; 3]; 27],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Module<'a> {
    pub id: u32,
    pub name: &'a str,
    mode: &'a str,
    pub file: &'a str,
    sha256: &'a str,
}

fn check_digest(bytes: &[u8], expected: &str) -> Result<()> {
    let mut digest = [0u8; 32];
    if expected.len() != 64
        || expected.bytes().any(|b| b.is_ascii_uppercase())
        || hex::decode_to_slice(expected, &mut digest).is_err()
    {
        return Err("invalid SHA-256 field");
    }
    if digest != <[u8; 32]>::from(Sha256::digest(bytes)) {
        return Err("boot payload SHA-256 mismatch");
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    name.len() <= 255
        && name.split('.').all(|part| {
            let mut chars = part.bytes();
            chars.next().is_some_and(|b| b.is_ascii_lowercase())
                && chars.all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
                })
        })
}

impl<'a> Index<'a> {
    /// Revision 7 products with the resident binding catalog enter Alpine.
    /// Only the separate native boot product runs the scheduled user pair.
    pub fn revision(&self) -> u32 {self.revision}

    pub fn native_users(&self) -> bool {
        self._bindings.is_none()
    }

    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.is_empty() || bytes.len() as u64 > INDEX_LIMIT {
            return Err("invalid boot.index length");
        }
        if bytes.starts_with(b"GMI1") {
            let parsed=if bytes.len()==64{glenda_module::assembly::minimal::parse(bytes)?}
            else if glenda_module::assembly::chimera::deployment::candidate(bytes) {
                glenda_module::assembly::chimera::deployment::parse(bytes)?
            } else {glenda_module::assembly::rescue::parse(bytes)?};
            return Ok(Self{binary:Some((parsed.core(),parsed.development())),version:1,abi:1,revision:10,
                product:None,kernel:"kernel.fatelf",_approval:None,_bindings:None,sha256:"",modules:ArrayVec::new()});
        }
        let (index, used) =
            serde_json_core::from_slice::<Self>(bytes).map_err(|_| "invalid boot.index JSON")?;
        if used != bytes.len()
            || index.version != 1
            || index.abi != 1
            || index.revision != if index.product.is_some() {10} else {7}
            || index.kernel != "kernel.fatelf"
        {
            return Err("unsupported boot.index");
        }
        for (i, item) in index.modules.iter().enumerate() {
            let expected = i as u32 + 2;
            let mut name = ArrayString::<12>::new();
            write!(name, "m{expected:07}.fat").map_err(|_| "invalid module ID")?;
            if item.id != expected
                || item.file != name.as_str()
                || item.name == INDEX_FILE
                || !valid_name(item.name)
                || !matches!(item.mode, "kernel" | "user")
                || index.modules[..i].iter().any(|prev| prev.name == item.name)
            {
                return Err("invalid or duplicate boot module");
            }
        }
        Ok(index)
    }

    pub fn binary(&self)->bool { self.binary.is_some() }

    pub fn check_product(&self, bytes: &[u8], machine: u16) -> Result<()> {
        if let Some((_,dev))=self.binary {
            return glenda_module::assembly::inspect_kernel(bytes,dev.then_some(machine),|abi,_|{
                if abi.osabi!=0 || abi.version!=0 || (matches!(abi.machine,62|183) && abi.flags!=0) {
                    return Err("unsupported kernel target ABI");
                }
                Ok(())
            });
        }
        if let Some(p) = &self.product {
            if (p.dev_slice != 0 && p.dev_slice != machine)
                || bytes.get(6) != Some(&if p.dev_slice==0 {4} else {1})
            {
                return Err("incorrect product slice set");
            }
            match p.personality {
                "linux-fabric" if p.rootfs.is_some() && self._bindings.is_some() &&
                    self.modules.iter().any(|m|m.name=="linux-persona" && m.mode=="kernel"
                        && Some(m.sha256)==p.service) => (),
                "system" if p.rootfs.is_none() && p.service.is_none() => (),
                "native" | "vm1" | "xnu-vm" | "xnu-hosted"
                    if self._bindings.is_none() && p.rootfs.is_some()
                        && (p.personality == "native" || machine == 183)
                        && self.modules.first().is_some_and(|m| {
                            Some(m.sha256)==p.service && m.mode=="kernel" &&
                            m.name==if p.personality=="native" {"native-execution"} else {"chimera"}
                        }) => (),
                _ => return Err("incompatible startup product"),
            }
        }
        Ok(())
    }

    pub fn check_kernel(&self, bytes: &[u8]) -> Result<()> {
        if let Some((digest,_))=self.binary {
            if digest!=<[u8;32]>::from(Sha256::digest(bytes)){return Err("GMI1 kernel digest mismatch");}
            return Ok(());
        }
        check_digest(bytes, self.sha256)
    }
}

impl Module<'_> {
    /// Check container identity only. The privileged module manager must still
    /// validate imports and relocations, then obtain separate execution rights.
    pub fn check(&self, bytes: &[u8], machine: u16) -> Result<()> {
        check_digest(bytes, self.sha256)?;
        image::select(bytes, machine, elf::abi::ET_DYN)?;
        Ok(())
    }
}
