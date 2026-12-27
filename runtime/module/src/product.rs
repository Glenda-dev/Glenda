//! Product-level authorization extends the legacy catalog without changing
//! what an old signature can authorize. Only a product with a verified role
//! may use an additional startup service or read-only root volume.
use super::{Result, matches_digest};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The signed startup role is always id 2. This optional Unix provider
/// set has fixed IDs 3 through 11, independent of host directory order.
pub const UNIX_PROVIDERS:[&str;9]=["communication","event","network","time","unix-files","unix-process","unix-socket","unix-wait","virtio-net"];
pub const CLUSTER_PROVIDERS:[&str;10]=["communication","event","network","time","unix-files","unix-process","unix-socket","unix-wait","virtio-blk","virtio-net"];

pub fn startup_message<'a>(
    kernel:&str, profile:Personality, modules:impl IntoIterator<Item=(&'a str,&'a str)>
)->Result<[u8;160]> {
    let main=profile.service().ok_or("no startup service")?;
    let mut data=[0;160];
    let domain=b"Glenda/1/10/startup";
    data[..domain.len()].copy_from_slice(domain);
    hex::decode_to_slice(kernel,&mut data[32..64]).map_err(|_|"kernel digest")?;
    let mut digest=Sha256::new();
    let mut count=0usize;
    let mut providers: &[&str]=&UNIX_PROVIDERS;
    for (name,hash) in modules {
        if count==UNIX_PROVIDERS.len() && name=="virtio-blk" {
            providers=&CLUSTER_PROVIDERS;
        }
        let expected=if count==0 {main} else {
            *providers.get(count-1).filter(|_|profile==Personality::Native).ok_or("unexpected startup service")?
        };
        if name!=expected {return Err("startup service order");}
        let mut bytes=[0;32];
        hex::decode_to_slice(hash,&mut bytes).map_err(|_|"service digest")?;
        digest.update([name.len() as u8]);
        digest.update(name.as_bytes());
        digest.update(bytes);
        count+=1;
    }
    if count!=1 && count!=1+providers.len() {return Err("incomplete startup services");}
    data[64..96].copy_from_slice(&digest.finalize());
    Ok(data)
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Personality {
    System,
    LinuxFabric,
    Native,
    Vm1,
    XnuVm,
    XnuHosted,
}

impl Personality {
    pub const fn service(self) -> Option<&'static str> {
        match self {
            Self::System | Self::LinuxFabric => None,
            Self::Native => Some("native-execution"),
            Self::Vm1 | Self::XnuVm | Self::XnuHosted => Some("chimera"),
        }
    }

    pub const fn needs_vhe(self) -> bool {
        matches!(self, Self::Vm1 | Self::XnuVm)
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Product<'a> {
    /// Zero means all four slices. A nonzero value is the ELF machine
    /// of the explicitly requested development image.
    pub dev_slice: u16,
    pub personality: Personality,
    pub rootfs: Option<&'a str>,
    pub service: Option<&'a str>,
}

impl Product<'_> {
    pub fn bind(&self, legacy: &[u8; 160]) -> Result<[u8; 160]> {
        if !matches!(self.dev_slice, 0 | 62 | 183 | 243 | 258)
            || (self.personality != Personality::System) != self.rootfs.is_some()
            || self.rootfs.is_some() != self.service.is_some()
            || (!matches!(self.personality, Personality::System | Personality::LinuxFabric | Personality::Native)
                && !matches!(self.dev_slice, 0 | 183))
        {
            return Err("invalid product role");
        }
        let mut message = [0; 160];
        message[..16].copy_from_slice(b"Glenda-Product-1");
        message[16..18].copy_from_slice(&self.dev_slice.to_le_bytes());
        message[19]=10;
        message[18] = match self.personality {
            Personality::System => 0,
            Personality::LinuxFabric => 5,
            Personality::Native => 1,
            Personality::Vm1 => 2,
            Personality::XnuVm => 3,
            Personality::XnuHosted => 4,
        };
        message[32..64].copy_from_slice(&Sha256::digest(legacy));
        if let (Some(root),Some(service)) = (self.rootfs,self.service) {
            hex::decode_to_slice(root, &mut message[64..96]).map_err(|_| "rootfs digest")?;
            hex::decode_to_slice(service, &mut message[96..128]).map_err(|_| "startup digest")?;
        }
        Ok(message)
    }

    pub fn check_machine(&self, machine: u16) -> Result<()> {
        if (self.dev_slice != 0 && self.dev_slice != machine)
            || (machine != 183 && !matches!(self.personality,Personality::System | Personality::LinuxFabric | Personality::Native))
        {
            return Err("incompatible product machine");
        }
        Ok(())
    }

    pub fn root<'a>(&self, data: &'a [u8]) -> Result<Root<'a>> {
        if !matches_digest(data, self.rootfs.ok_or("missing root authority")?) {
            return Err("rootfs digest");
        }
        Root::parse(data)
    }
}

/// Immutable, canonical flat lookup over a standard newc archive. The
/// producer sorts names so that duplicate entries are detected in one pass.
#[derive(Clone, Copy)]
pub struct Root<'a>(&'a [u8]);

impl<'a> Root<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut last: &[u8] = &[];
        for item in moa_cpio::CpioArchive::new(bytes).entries() {
            let file = item.map_err(|_| "bad rootfs cpio")?;
            if !file.is_file() || file.name <= last || file.name.len() > 4095
                || file.name.contains(&0)
                || file.name.split(|c| *c == b'/').any(|s| s.is_empty() || s==b"." || s==b"..")
            {
                return Err("invalid rootfs member");
            }
            last = file.name;
        }
        if last.is_empty() {
            return Err("empty rootfs");
        }
        Ok(Self(bytes))
    }

    pub fn get(self, name: &[u8]) -> Result<&'a [u8]> {
        let name = name.strip_prefix(b"/").unwrap_or(name);
        for item in moa_cpio::CpioArchive::new(self.0).entries() {
            let file = item.map_err(|_| "bad rootfs cpio")?;
            if file.name == name {
                return Ok(file.data);
            }
        }
        Err("missing rootfs file")
    }

    pub fn name(self,index:usize)->Option<&'a [u8]> {
        moa_cpio::CpioArchive::new(self.0).entries().nth(index)?.ok().map(|v|v.name)
    }

    /// Both the builder and loader check the complete signed profile.
    /// Neither multi-M variant supports managed or fabric-backed images.
    pub fn go_smp(self) -> Result<bool> {
        use crate::assembly::fabric;
        let services = self.get(b"etc/glenda/services");
        let approved = match self.get(b"etc/glenda/runtime") {
            Ok(b"go-smp-v1\n") => services == Ok(b"unix-v1\n"),
            Ok(b"go-cluster-smp-v1\n") => services == Ok(b"cluster-v1\n")
                && matches!(self.get(b"etc/glenda/node"), Ok([1..=3]))
                && self.get(b"etc/glenda/node.json").is_ok_and(|v| (2..=1<<20).contains(&v.len()))
                && self.get(fabric::WORKER_TEXT).is_err()
                && self.get(fabric::PERSONA_MAP).is_err()
                && self.get(fabric::MEMORY).is_err(),
            _ => return Ok(false),
        };
        if !approved
            || self.get(b"etc/glenda/application").is_ok()
            || self.get(b"etc/glenda/web-move").is_ok()
            || self.get(fabric::PATH).is_ok()
        {
            return Err("invalid Go SMP provider profile");
        }
        Ok(true)
    }

    pub fn visit(self,mut f:impl FnMut(&'a [u8],&'a [u8])->Result<()>)->Result<()> {
        for item in moa_cpio::CpioArchive::new(self.0).entries() {
            let file=item.map_err(|_|"bad rootfs cpio")?;
            f(file.name,file.data)?;
        }
        Ok(())
    }

    pub fn bytes(self) -> &'a [u8] { self.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_signature_cannot_enable_another_role_or_install_partial_products() {
        let hash = "a".repeat(64);
        let base = Product{dev_slice:0,personality:Personality::Native,rootfs:Some(&hash),service:Some(&hash)};
        let old = [0;160];
        let native = base.bind(&old).unwrap();
        assert_ne!(native, old);
        let persona = Product {personality:Personality::LinuxFabric,..base};
        assert_ne!(native, persona.bind(&old).unwrap());
        assert!(Product {rootfs:None, service:None, ..persona}.bind(&old).is_err());
        assert!(Product {rootfs:None, ..persona}.bind(&old).is_err());
        assert!(Product {service:None, ..persona}.bind(&old).is_err());
        for p in [Product{dev_slice:183,..base},Product{personality:Personality::Vm1,..base}] {
            assert_ne!(native, p.bind(&old).unwrap());
            assert!(p.check_machine(62).is_err());
        }
        assert!(Product{service:None,..base}.bind(&old).is_err());
        assert!(Product{personality:Personality::System,..base}.bind(&old).is_err());
        assert!(Product{dev_slice:1,..base}.bind(&old).is_err());
        assert!(base.root(b"invalid").is_err());
    }
}
