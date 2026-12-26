#![no_std]
#![forbid(unsafe_code)]

//! Tree-local static PIE loader. The running kernel supplies the approved
//! public key. The media supplies signed digests, never host pointers.

use arrayvec::ArrayVec;
use elf::{ElfBytes, abi::*, endian::LittleEndian, file::Class, relocation::RelaIterator};
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub mod assembly;
pub mod chain;
pub mod resident;
pub mod product;
pub mod program;

type Result<T> = core::result::Result<T, &'static str>;
const PAGE: u64 = 4096;
pub const MAX_IMAGE: u64 = 2 << 20;
// Sorted by manifest name. Adding a role requires both a package adapter
// on the host and a corresponding target-side dispatch policy.
pub const NAMES: [&str; 24] = [
    "communication",
    "console",
    "device",
    "domain",
    "event",
    "execution",
    "ext4",
    "linux-persona",
    "memory",
    "network",
    "partition",
    "resource",
    "storage",
    "system",
    "time",
    "unix-files",
    "unix-process",
    "unix-socket",
    "unix-terminal",
    "unix-wait",
    "vfs",
    "views",
    "virtio-blk",
    "virtio-net",
];

#[derive(Debug)]
pub struct Image {
    pub entry: u64,
    pub name: &'static str,
    pub segments: ArrayVec<Segment, 8>,
}

#[derive(Debug, Clone, Copy)]
pub struct Segment {
    pub offset: u64,
    pub bytes: u64,
    pub flags: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index<'a> {
    version: u32,
    abi: u32,
    revision: u32,
    kernel: &'a str,
    approval: &'a str,
    #[serde(borrow)]
    product: Option<product::Product<'a>>,
    #[serde(borrow)]
    bindings: Option<resident::Policy<'a>>,
    sha256: &'a str,
    #[serde(borrow)]
    modules: ArrayVec<Item<'a>, { NAMES.len() }>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item<'a> {
    id: u32,
    name: &'a str,
    mode: &'a str,
    file: &'a str,
    sha256: &'a str,
}

fn matches_digest(data: &[u8], text: &str) -> bool {
    let mut expected = [0u8; 32];
    hex::decode_to_slice(text, &mut expected).is_ok()
        && expected == <[u8; 32]>::from(Sha256::digest(data))
}

fn word(s: &[u8]) -> u64 {
    u64::from_le_bytes(s.try_into().expect("fixed size ELF word"))
}

fn select(fat: &[u8], machine: u16) -> Result<&[u8]> {
    select_elf(fat, machine, false)
}

/// Native executables may be position dependent. Service modules are always PIE.
pub fn select_elf(fat: &[u8], machine: u16, executable: bool) -> Result<&[u8]> {
    let head = fat.get(..8).ok_or("short FatELF")?;
    if head[..6] != [0xfa, 0x70, 0x0e, 0x1f, 1, 0] || !(1..=4).contains(&head[6]) || head[7] != 0 {
        return Err("module container");
    }
    let mut end = 8 + 24 * head[6] as usize;
    let records = fat.get(8..end).ok_or("short module directory")?;
    let mut last = 0;
    let mut selected = None;
    for r in records.as_chunks::<24>().0 {
        let isa = u16::from_le_bytes([r[0], r[1]]);
        let off = word(&r[8..16]) as usize;
        let size = word(&r[16..24]) as usize;
        if !matches!(isa, EM_X86_64 | EM_AARCH64 | EM_RISCV | EM_LOONGARCH)
            || isa <= last
            || r[4..8] != [2, 1, 0, 0]
            || off < end
            || !off.is_multiple_of(PAGE as usize)
            || size < 64
        {
            return Err("module directory");
        }
        last = isa;
        end = off.checked_add(size).ok_or("slice overflow")?;
        let bytes = fat.get(off..end).ok_or("truncated module")?;
        if bytes[0..7] != [0x7f, b'E', b'L', b'F', 2, 1, 1]
            || bytes[7..9] != r[2..4]
            || (bytes[16..18] != ET_DYN.to_le_bytes() && !(executable && bytes[16..18] == ET_EXEC.to_le_bytes()))
            || bytes[18..20] != r[0..2]
        {
            return Err("module identity");
        }
        if isa == machine {
            selected = Some(bytes)
        }
    }
    if end != fat.len() {
        return Err("module trailer");
    }
    selected.ok_or("module machine absent")
}

/// Canonical bytes signed by the build authority. The domain fixes the
/// format, ABI revision, privilege, names and their order. An absent slot
/// and a present slot with an all-zero digest have distinct encodings.
pub fn message(
    kernel: &str,
    hashes: [Option<&str>; NAMES.len()],
    bindings: Option<&resident::Policy<'_>>,
) -> Result<[u8; 160]> {
    let mut data = [0; 160];
    hex::decode_to_slice(kernel, &mut data[62..94]).map_err(|_| "kernel digest")?;
    if NAMES
        .iter()
        .zip(hashes)
        .all(|(&name, hash)| hash.is_none() || matches!(name, "execution" | "virtio-blk"))
    {
        if bindings.is_some() {
            return Err("bindings on a diagnostic product");
        }
        // Preserve the compact two-leaf approval format byte-for-byte.
        let domain = b"Glenda/1/7/kernel/execution/virtio-blk";
        data[..domain.len()].copy_from_slice(domain);
        for (name, hash) in NAMES.into_iter().zip(hashes) {
            if let Some(value) = hash {
                let start = if name == "execution" { 94 } else { 127 };
                data[start] = 1;
                hex::decode_to_slice(value, &mut data[start + 1..start + 33])
                    .map_err(|_| "module digest")?;
            }
        }
    } else {
        if hashes.contains(&None) {
            return Err("incomplete resident modules");
        }
        let policy = bindings.ok_or("missing resident bindings")?;
        data[126..158].copy_from_slice(&policy.digest()?);
        let domain = b"Glenda/1/7/kernel/resident-v2";
        data[..domain.len()].copy_from_slice(domain);
        let mut digest = Sha256::new();
        for (name, hash) in NAMES.into_iter().zip(hashes) {
            if let Some(value) = hash {
                let mut bytes = [0u8; 32];
                hex::decode_to_slice(value, &mut bytes).map_err(|_| "module digest")?;
                digest.update([name.len() as u8]);
                digest.update(name.as_bytes());
                digest.update(bytes);
            }
        }
        data[94..126].copy_from_slice(&digest.finalize());
    }
    Ok(data)
}

/// Boot-only ABI. This role cannot be combined with any ordinary module.
/// The resident role array, its exact cardinality and both older signature
/// domains remain independent of diagnostic builds.
pub const GO_DIAGNOSTIC: &str = "go-receive";

/// All four roles are mandatory and their order is part of this private ABI.
pub const GO_CHAIN: [&str; 4] = ["go-chain-a", "go-chain-b", "go-chain-c", "go-chain-d"];

pub fn chain_message(kernel: &str, modules: [&str; 4]) -> Result<[u8; 160]> {
    let mut data = [0; 160];
    let domain = b"Glenda/1/7/kernel/go-chain-v1";
    data[..domain.len()].copy_from_slice(domain);
    hex::decode_to_slice(kernel, &mut data[62..94]).map_err(|_| "kernel digest")?;
    let mut digest = Sha256::new();
    for (name, hash) in GO_CHAIN.into_iter().zip(modules) {
        let mut bytes = [0; 32];
        hex::decode_to_slice(hash, &mut bytes).map_err(|_| "chain digest")?;
        digest.update(name.as_bytes());
        digest.update(bytes);
    }
    data[94..126].copy_from_slice(&digest.finalize());
    Ok(data)
}

pub fn diagnostic_message(kernel: &str, module: &str) -> Result<[u8; 160]> {
    let mut data = [0; 160];
    let domain = b"Glenda/1/7/kernel/go-receive-v1";
    data[..domain.len()].copy_from_slice(domain);
    hex::decode_to_slice(kernel, &mut data[62..94]).map_err(|_| "kernel digest")?;
    hex::decode_to_slice(module, &mut data[94..126]).map_err(|_| "module digest")?;
    Ok(data)
}

fn valid_file(s: &str, id: u32) -> bool {
    s.strip_prefix('m')
        .and_then(|s| s.strip_suffix(".fat"))
        .is_some_and(|digits| {
            digits.len() == 7
                && digits.bytes().all(|b| b.is_ascii_digit())
                && digits.parse::<u32>() == Ok(id)
        })
}

/// Only a verified manifest can select a module for the private staging area.
pub struct Approval<'a> {
    catalog: Index<'a>,
}

impl<'a> Approval<'a> {
    pub fn verify(index: &'a [u8], count: usize, public: &str) -> Result<Self> {
        use ed25519_dalek::{Signature, VerifyingKey};
        let (catalog, len) =
            serde_json_core::from_slice::<Index>(index).map_err(|_| "module manifest")?;
        if len != index.len()
            || catalog.version != 1
            || catalog.abi != 1
            || catalog.revision != if catalog.product.is_some() {10} else {7}
            || catalog.kernel != "kernel.fatelf"
            || catalog.modules.len() != count
        {
            return Err("module product");
        }
        if let Some(p)=catalog.product && p.personality==product::Personality::LinuxFabric &&
            (catalog.bindings.is_none() || !catalog.modules.iter().any(|m|m.name=="linux-persona" &&
                  m.mode=="kernel" && Some(m.sha256)==p.service)) {
            return Err("linux fabric service authority");
        }
        let startup = catalog.product.and_then(|p| p.personality.service());
        if startup.is_some() && (catalog.bindings.is_some() || count == 0) {
            return Err("invalid startup services");
        }
        let mut hashes = [None; NAMES.len()];
        let mut diagnostic = None;
        let chain = catalog.modules.iter().any(|m| GO_CHAIN.contains(&m.name));
        let mut chain_hashes = [""; 4];
        let mut prev = None;
        for (i, item) in catalog.modules.iter().enumerate() {
            if let Some(name) = startup {
                if item.id != i as u32 + 2 || item.mode != "kernel"
                    || !valid_file(item.file, item.id)
                    || (i==0 && (item.name!=name || catalog.product.and_then(|p| p.service) != Some(item.sha256))) {
                    return Err("startup service authority");
                }
                continue;
            }
            if chain {
                if count != GO_CHAIN.len()
                    || item.name != GO_CHAIN[i]
                    || item.id != i as u32 + 2
                    || item.mode != "kernel"
                    || !valid_file(item.file, item.id)
                    || catalog.bindings.is_some()
                {
                    return Err("chain module authority");
                }
                chain_hashes[i] = item.sha256;
                continue;
            }
            if item.name == GO_DIAGNOSTIC {
                if count != 1
                    || item.id != 2
                    || item.mode != "kernel"
                    || !valid_file(item.file, 2)
                    || catalog.bindings.is_some()
                {
                    return Err("diagnostic module authority");
                }
                diagnostic = Some(item.sha256);
                continue;
            }
            let pos = NAMES
                .iter()
                .position(|&n| n == item.name)
                .ok_or("unknown module")?;
            if item.id != i as u32 + 2
                || !valid_file(item.file, item.id)
                || prev.is_some_and(|p| p >= pos)
                || item.mode != "kernel"
            {
                return Err("module authority");
            }
            hashes[pos] = Some(item.sha256);
            prev = Some(pos);
        }
        let mut key = [0; 32];
        let mut sig = [0; 64];
        hex::decode_to_slice(public, &mut key).map_err(|_| "approval key")?;
        hex::decode_to_slice(catalog.approval, &mut sig).map_err(|_| "approval signature")?;
        let key = VerifyingKey::from_bytes(&key).map_err(|_| "approval key")?;
        let signed = match diagnostic {
            _ if startup.is_some()=>product::startup_message(catalog.sha256,catalog.product.ok_or("missing product")?.personality,
                catalog.modules.iter().map(|m|(m.name,m.sha256)))?,
            Some(hash) => diagnostic_message(catalog.sha256, hash)?,
            None if chain => chain_message(catalog.sha256, chain_hashes)?,
            None => message(catalog.sha256, hashes, catalog.bindings.as_ref())?,
        };
        let signed = if let Some(product) = catalog.product {
            product.bind(&signed)?
        } else { signed };
        key.verify_strict(&signed, &Signature::from_bytes(&sig))
            .map_err(|_| "unapproved module catalog")?;
        Ok(Self { catalog })
    }

    pub fn product(&self) -> Option<product::Product<'a>> {
        self.catalog.product
    }

    pub fn policy(&self) -> Option<&resident::Policy<'a>> {
        self.catalog.bindings.as_ref()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.catalog.modules.iter().any(|item| item.name == name)
    }

    pub fn load(
        &self,
        id: u32,
        fat: &[u8],
        machine: u16,
        base: u64,
        memory: &mut [u8],
    ) -> Result<Image> {
        let item = self
            .catalog
            .modules
            .iter()
            .find(|m| m.id == id)
            .ok_or("module id")?;
        if !matches_digest(fat, item.sha256) {
            return Err("module container digest");
        }
        let name = NAMES
            .into_iter()
            .chain(self.catalog.product.and_then(|p| p.personality.service()))
            .chain([GO_DIAGNOSTIC])
            .chain(GO_CHAIN)
            .find(|&n| n == item.name)
            .ok_or("unknown module")?;
        let image = materialize(select(fat, machine)?, machine, base, memory)?;
        Ok(Image { name, ..image })
    }
}

/// Host and target both validate the file before it can be executable.
/// The destination must be private, writable and non-executable throughout.
pub fn materialize(bytes: &[u8], machine: u16, base: u64, memory: &mut [u8]) -> Result<Image> {
    let limit = MAX_IMAGE.min(memory.len() as u64);
    if !matches!(machine, EM_X86_64 | EM_AARCH64 | EM_RISCV | EM_LOONGARCH)
        || base == 0
        || !base.is_multiple_of(PAGE)
        || base.checked_add(limit).is_none()
    {
        return Err("module range");
    }
    let elf = ElfBytes::<LittleEndian>::minimal_parse(bytes).map_err(|_| "bad ELF")?;
    let h = elf.ehdr;
    if h.class != Class::ELF64
        || h.osabi != 0
        || h.abiversion != 0
        || h.e_type != ET_DYN
        || h.e_machine != machine
        || h.version != 1
        || h.e_phnum > 32
    {
        return Err("module ELF type");
    }
    let programs = elf.segments().ok_or("module segments")?;
    let mut segments = ArrayVec::<Segment, 8>::new();
    let mut entry_ok = false;
    let mut dynamic = None;
    for i in 0..h.e_phnum as usize {
        let p = programs.get(i).map_err(|_| "module program")?;
        match p.p_type {
            PT_NULL | PT_PHDR | PT_GNU_RELRO | PT_NOTE | PT_GNU_EH_FRAME => continue,
            0x70000003 if machine == EM_RISCV => continue,
            PT_GNU_STACK if p.p_flags & PF_X == 0 => continue,
            PT_DYNAMIC if dynamic.is_none() => {
                dynamic = Some(elf.segment_data(&p).map_err(|_| "module dynamic")?);
                continue;
            }
            PT_LOAD => (),
            _ => return Err("unsupported module segment"),
        }
        if !matches!(p.p_flags, 4..=6)
            || p.p_memsz == 0
            || p.p_filesz > p.p_memsz
            || !p.p_align.is_power_of_two()
            || p.p_align > PAGE
            || (p.p_offset % PAGE != p.p_vaddr % PAGE)
        {
            return Err("module load geometry");
        }
        let start = p.p_vaddr & !(PAGE - 1);
        let end = p
            .p_vaddr
            .checked_add(p.p_memsz)
            .and_then(|v| v.checked_next_multiple_of(PAGE))
            .filter(|&v| v <= limit)
            .ok_or("module extent")?;
        if segments
            .iter()
            .any(|s| start < s.offset + s.bytes && s.offset < end)
        {
            return Err("shared module page");
        }
        let flags = match p.p_flags {
            PF_R => 1,
            5 => 5,
            6 => 3,
            _ => unreachable!(),
        };
        segments
            .try_push(Segment {
                offset: start,
                bytes: end - start,
                flags,
            })
            .map_err(|_| "too many loads")?;
        let data = elf.segment_data(&p).map_err(|_| "module file range")?;
        let dest = &mut memory[start as usize..end as usize];
        dest.fill(0);
        let at = (p.p_vaddr - start) as usize;
        dest[at..at + data.len()].copy_from_slice(data);
        entry_ok |= flags == 5 && (p.p_vaddr..p.p_vaddr + p.p_filesz).contains(&h.e_entry);
    }
    if !entry_ok
        || !h.e_entry.is_multiple_of(match machine {
            EM_AARCH64 => 4,
            EM_RISCV => 2,
            _ => 1,
        })
    {
        return Err("module entry");
    }
    if let Some(table) = dynamic {
        relocate(table, memory, &segments, machine, base)?;
    }
    Ok(Image {
        entry: base + h.e_entry,
        name: "",
        segments,
    })
}

fn relocate(
    table: &[u8],
    memory: &mut [u8],
    segments: &[Segment],
    machine: u16,
    base: u64,
) -> Result<()> {
    let mut rela = [None; 3];
    let mut terminated = false;
    if !table.len().is_multiple_of(16) {
        return Err("dynamic size");
    }
    for item in table.as_chunks::<16>().0 {
        let tag = word(&item[..8]) as i64;
        let val = word(&item[8..]);
        if terminated && (tag != 0 || val != 0) {
            return Err("dynamic trailer");
        }
        match tag {
            DT_NULL => terminated = true,
            DT_RELA | DT_RELASZ | DT_RELAENT => {
                if rela[(tag - DT_RELA) as usize].replace(val).is_some() {
                    return Err("duplicate relocation tag");
                }
            }
            DT_HASH | DT_GNU_HASH | DT_SYMTAB | DT_SYMENT | DT_STRTAB | DT_STRSZ | DT_RELACOUNT => {
            }
            _ => return Err("dynamic dependency"),
        }
    }
    if !terminated {
        return Err("unterminated dynamic table");
    }
    if rela == [None; 3] {
        return Ok(());
    }
    let [Some(start), Some(size), Some(24)] = rela else {
        return Err("incomplete RELA");
    };
    let inside = |off: u64, n: u64, flags: u32| {
        segments.iter().any(|s| {
            (flags == 0 || s.flags == flags)
                && off >= s.offset
                && off
                    .checked_add(n)
                    .is_some_and(|end| end <= s.offset + s.bytes)
        })
    };
    if !size.is_multiple_of(24) || size > 4096 * 24 || !inside(start, size, 1) {
        return Err("RELA range");
    }
    let expected = match machine {
        EM_AARCH64 => R_AARCH64_RELATIVE,
        EM_RISCV => R_RISCV_RELATIVE,
        EM_LOONGARCH => 3, // R_LARCH_RELATIVE
        EM_X86_64 => R_X86_64_RELATIVE,
        _ => return Err("module machine"),
    };
    let mut previous = None;
    for off in (start..start + size).step_by(24) {
        let r = RelaIterator::new(
            LittleEndian,
            Class::ELF64,
            &memory[off as usize..off as usize + 24],
        )
        .next()
        .ok_or("RELA record")?;
        if r.r_sym != 0
            || r.r_type != expected
            || !r.r_offset.is_multiple_of(8)
            || previous.is_some_and(|prev| prev >= r.r_offset)
            || !inside(r.r_offset, 8, 3)
            || r.r_addend < 0
            || !inside(r.r_addend as u64, 1, 0)
        {
            return Err("relative relocation");
        }
        previous = Some(r.r_offset);
        let ptr = base + r.r_addend as u64;
        memory[r.r_offset as usize..r.r_offset as usize + 8].copy_from_slice(&ptr.to_le_bytes());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> [u8; 64] {
        let mut data = [0; 64];
        for (i, (tag, value)) in [(DT_RELA, 0u64), (DT_RELASZ, 24), (DT_RELAENT, 24)]
            .into_iter()
            .enumerate()
        {
            data[i * 16..i * 16 + 8].copy_from_slice(&tag.to_le_bytes());
            data[i * 16 + 8..i * 16 + 16].copy_from_slice(&value.to_le_bytes());
        }
        data
    }

    #[test]
    fn relative_relocation_may_only_patch_an_aligned_data_word() {
        let segments = [
            Segment {
                offset: 0,
                bytes: PAGE,
                flags: 1,
            },
            Segment {
                offset: PAGE,
                bytes: PAGE,
                flags: 5,
            },
            Segment {
                offset: PAGE * 2,
                bytes: PAGE,
                flags: 3,
            },
        ];
        for (machine, kind) in [
            (EM_X86_64, R_X86_64_RELATIVE),
            (EM_RISCV, R_RISCV_RELATIVE),
            (EM_LOONGARCH, 3),
            (EM_AARCH64, R_AARCH64_RELATIVE),
        ] {
            let patch = |offset: u64, info: u64, addend: u64| {
                let mut memory = [0u8; 12288];
                memory[0..8].copy_from_slice(&offset.to_le_bytes());
                memory[8..16].copy_from_slice(&info.to_le_bytes());
                memory[16..24].copy_from_slice(&addend.to_le_bytes());
                relocate(&table(), &mut memory, &segments, machine, 0x80000000)?;
                Ok::<u64, &str>(word(&memory[8192..8200]))
            };
            assert_eq!(patch(8192, kind as u64, 4096), Ok(0x80001000));
            for (to, rel, add) in [
                (0, kind as u64, 4096),
                (4096, kind as u64, 0),
                (8193, kind as u64, 0),
                (8192, kind as u64 | (1 << 32), 4096),
                (8192, 0, 0),
                (8192, kind as u64, u64::MAX),
                (8192, kind as u64, 12288),
            ] {
                assert!(patch(to, rel, add).is_err());
            }
        }
    }

    #[test]
    fn dependencies_or_partial_rela_metadata_are_rejected() {
        for tag in [
            DT_NEEDED, DT_TEXTREL, DT_JMPREL, DT_INIT, DT_FINI, DT_RELASZ, DT_NULL,
        ] {
            let mut dynamic = table();
            dynamic[..8].copy_from_slice(&tag.to_le_bytes());
            assert!(relocate(&dynamic, &mut [], &[], EM_AARCH64, 4096).is_err());
        }
    }

    #[test]
    fn malformed_or_unapproved_products_fail_closed() {
        for bytes in [&[][..], b"{}", b"null", b"{\"modules\":[]}"] {
            assert!(Approval::verify(bytes, 2, "").is_err());
        }
        for n in 0..512 {
            let data = [0xffu8; 512];
            assert!(select(&data[..n], EM_RISCV).is_err());
            assert!(materialize(&data[..n], EM_RISCV, 4096, &mut [0; 4096]).is_err());
        }
    }
}
