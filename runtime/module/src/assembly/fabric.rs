//! Signed native root's QEMU-only PCI placement profile. Backend
//! identifiers are supplied by the trusted QEMU launcher, never by a guest.
use super::*;
use crate::product::Root;
pub const PATH: &[u8] = b"etc/glenda/fabric.bin";
pub const MEMORY: &[u8] = b"lib/glenda/memory.rel";
pub const ABI: &[u8] = b"lib/glenda/memory.abi";
pub const NIC: u64 = 2 << 20;
pub const APP: u64 = 256 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub slot: u64,
    pub participants: u64,
    pub offset: u64,
    pub bytes: u64,
    pub backing: [u64; 2],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub node: u64,
    pub epoch: u64,
    pub nic: Device,
    pub app: Option<Device>,
}
impl Profile {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        r.header(b"GFQ1")?;
        let slots = r.u32()?;
        check(bytes.len() == 128 && matches!(slots, 1 | 2), "QEMU fabric profile")?;
        let node = r.u64()?;
        let epoch = r.u64()?;
        check((1..=3).contains(&node) && epoch != 0, "fabric membership")?;
        let mut device = || -> Result<Device> {
            Ok(Device {
                slot: r.u64()?,
                participants: r.u64()?,
                offset: r.u64()?,
                bytes: r.u64()?,
                backing: [r.u64()?, r.u64()?],
            })
        };
        let nic = device()?;
        let app = device()?;
        check(
            nic.slot == 8
                && nic.participants == 1 << (node - 1)
                && nic.bytes == NIC
                && nic.offset.is_multiple_of(NIC)
                && nic.offset.checked_add(NIC).is_some()
                && nic.backing != [0; 2],
            "fabric NIC assignment",
        )?;
        let shared = slots == 2 && node != 3;
        if !shared {
            check(bytes[80..] == [0; 48], "unexpected application backing")?;
        } else {
            check(
                app.slot == 9
                    && app.participants == 3
                    && app.offset == 0
                    && app.bytes == APP
                    && app.backing != [0; 2]
                    && app.backing != nic.backing,
                "application backing",
            )?;
        }
        Ok(Self {
            node,
            epoch,
            nic,
            app: shared.then_some(app),
        })
    }
    pub fn read(root: Root<'_>) -> Result<Option<Self>> {
        let profile = root.get(PATH).ok().map(Self::parse).transpose()?;
        let app = profile.is_some_and(|p| p.app.is_some());
        check(
            root.get(ABI).is_ok() == app && root.get(MEMORY).is_ok() == app,
            "unexpected memory manager",
        )?;
        if app {
            memory(root, 183)?;
        }
        Ok(profile)
    }
}
pub fn memory<'a>(root: Root<'a>, machine: u16) -> Result<(Contract<'a>, &'a [u8])> {
    let c = Contract::parse(root.get(ABI)?)?;
    check(
        c.name == "memory"
            && c.mode == 2
            && c.kind == 2
            && c.machines().eq([62, 183, 243, 258])
            && c.imports().len() == 0
            && c.exports().len() == 0,
        "memory package",
    )?;
    let mut selected = None;
    image::fat(root.get(MEMORY)?, c.machines(), |abi, s| {
        rescue::validate(c, s, abi.machine)?;
        if machine == abi.machine {
            selected = Some(s);
        }
        Ok(())
    })?;
    Ok((c, selected.ok_or("missing memory slice")?))
}

/// Private signed fixture policy for one Linux Persona file. A byte-exact
/// copy in the filesystem identifies the object at mmap time. No address
/// or participant numbers from the calling program are accepted.
pub const WORKER_TEXT:&[u8]=b"etc/glenda/worker.rx";
pub const PERSONA_MAP: &[u8] = b"etc/glenda/persona.map";
#[derive(Clone, Copy)]
pub struct FilePermit {
    pub record: [u8; 192],
    pub node: u64,
    pub inode: u64,
    pub offset: u64,
    pub bytes: u64,
    pub allocation: u64,
    pub join: u64,
    pub manager: u64,
    pub access: u64,
}
impl FilePermit {
    pub fn read(root: Root<'_>) -> Result<Self> {
        let record: [u8; 192] = root
            .get(PERSONA_MAP)?
            .try_into()
            .map_err(|_| "persona map size")?;
        Self::decode(record, root.get(PATH)?)
    }
    fn decode(record: [u8; 192], profile: &[u8]) -> Result<Self> {
        check(profile == &record[..128], "persona map identity")?;
        let p = Profile::parse(&record[..128])?;
        let mut r = Reader(&record[128..]);
        let inode = r.u64()?;
        let owner = r.u64()?;
        let offset = r.u64()?;
        let bytes = r.u64()?;
        let allocation = r.u64()?;
        let join = r.u64()?;
        let manager = r.u64()?;
        let access = r.u64()?;
        check(
            p.app.is_some()
                && owner == 1
                && inode > 1
                && inode <= u32::MAX.into()
                && allocation != 0
                && join != 0
                && manager != 0
                && matches!(access, 1 | 3)
                && offset.is_multiple_of(4096)
                && bytes.is_multiple_of(4096)
                && bytes != 0
                && offset.checked_add(bytes).is_some_and(|end| end <= APP),
            "persona map policy",
        )?;
        Ok(Self {
            record,
            node: p.node,
            inode,
            offset,
            bytes,
            allocation,
            join,
            manager,
            access,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record() -> [u8; 192] {
        let mut out = [0; 192];
        out[..16].copy_from_slice(b"GFQ1\x01\0\0\0\x80\0\0\0\x02\0\0\0");
        let words = [
            1, 17, 8, 1, 0, NIC, 1, 0, 9, 3, 0, APP, 2, 0, 42, 1, 0, 4096, 1, 1, 1, 3,
        ];
        for (dst, word) in out[16..].as_chunks_mut::<8>().0.iter_mut().zip(words) {
            *dst = word.to_le_bytes();
        }
        out
    }
    #[test]
    fn policy_is_bound_to_exact_backing_granule_and_participant() {
        let input = record();
        let profile = &input[..128];
        let p = FilePermit::decode(input, profile).unwrap();
        assert_eq!((p.inode, p.node, p.bytes), (42, 1, 4096));
        for (index, bad) in [
            (128, 0u64),
            (136, 2),
            (144, 1),
            (144, APP),
            (144, u64::MAX - 4095),
            (152, 0),
            (152, 4095),
            (160, 0),
            (168, 0),
            (176, 0),
            (184, 2),
            (184, 7),
        ] {
            let mut altered = input;
            altered[index..index + 8].copy_from_slice(&bad.to_le_bytes());
            assert!(
                FilePermit::decode(altered, profile).is_err(),
                "word at {index}"
            );
        }
        let mut other = input;
        other[112] = 3;
        assert!(Profile::parse(&other[..128]).is_ok());
        assert!(FilePermit::decode(other, profile).is_err());
        other[112] = 1;
        assert!(Profile::parse(&other[..128]).is_err());
        let mut c = input;
        c[16] = 3;
        c[40] = 4;
        c[80..128].fill(0);
        assert!(Profile::parse(&c[..128]).unwrap().app.is_none());
        assert!(FilePermit::decode(c, &c[..128]).is_err());
        // A NIC-only profile must not carry an application grant or an
        // implicit second slot. The legacy shared form still requires it.
        let mut private = input;
        private[12] = 1;
        assert!(Profile::parse(&private[..128]).is_err());
        private[80..128].fill(0);
        assert!(Profile::parse(&private[..128]).unwrap().app.is_none());
        assert!(FilePermit::decode(private, &private[..128]).is_err());
        private[12] = 2;
        assert!(Profile::parse(&private[..128]).is_err());
    }
}
