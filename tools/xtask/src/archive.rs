//! Host checks are independent of the no_std firmware decoder.
use crate::config::Isa;
use anyhow::{Context, Result, ensure};
use elf::{ElfBytes, abi::*, endian::LittleEndian, file::Class};
use std::collections::BTreeMap;

const PAGE: usize = 4096;
const MAGIC: u32 = 0x1f0e70fa;
const HEADER: usize = 8;
const RECORD: usize = 24;

pub fn kernel(bytes: &[u8], isa: Isa) -> Result<u64> {
    let image = ElfBytes::<LittleEndian>::minimal_parse(bytes)?;
    let header = image.ehdr;
    ensure!(
        header.class == Class::ELF64
            && header.osabi == 0
            && header.abiversion == 0
            && header.e_machine == isa.machine()
            && header.e_type == ET_EXEC
            && header.version == 1,
        "invalid {} kernel ELF header",
        isa.name()
    );
    let mut ranges = Vec::new();
    let mut executable = false;
    let programs = image.segments().context("no program headers")?;
    for i in 0..header.e_phnum as usize {
        let segment = programs.get(i)?;
        ensure!(
            !matches!(segment.p_type, PT_DYNAMIC | PT_INTERP),
            "kernel requires a dynamic loader"
        );
        if segment.p_type != PT_LOAD {
            continue;
        }
        ensure!(
            segment.p_vaddr >= 0xffff_ffc0_0000_0000
                && segment.p_align.is_power_of_two()
                && segment.p_vaddr % segment.p_align == segment.p_offset % segment.p_align
                && segment.p_vaddr % PAGE as u64 == 0,
            "bad kernel segment alignment or low address"
        );
        ensure!(
            segment.p_filesz <= segment.p_memsz
                && segment.p_memsz != 0
                && segment
                    .p_offset
                    .checked_add(segment.p_filesz)
                    .is_some_and(|end| end <= bytes.len() as u64),
            "kernel segment out of bounds"
        );
        ensure!(
            matches!(segment.p_flags, 4..=6),
            "kernel segment must be R, RW or RX"
        );
        let start = segment.p_vaddr;
        let end = start
            .checked_add(segment.p_memsz)
            .context("kernel virtual range overflow")?;
        ensure!(
            ranges.iter().all(|&(lo, hi)| end <= lo || start >= hi),
            "overlapping kernel segments"
        );
        ranges.push((start, end));
        executable |= segment.p_flags & PF_X != 0
            && (start..start + segment.p_filesz).contains(&header.e_entry);
    }
    ensure!(
        executable,
        "entry is not inside a file-backed executable segment"
    );
    Ok(header.e_entry)
}

fn field<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N]> {
    let end = offset.checked_add(N).context("header offset overflow")?;
    Ok(bytes
        .get(offset..end)
        .context("truncated binary header")?
        .try_into()?)
}

pub fn firmware(bytes: &[u8], isa: Isa) -> Result<()> {
    ensure!(bytes.starts_with(b"MZ"), "expected PE32+ executable");
    let pe = u32::from_le_bytes(field(bytes, 0x3c)?) as usize;
    ensure!(field::<4>(bytes, pe)? == *b"PE\0\0", "PE signature missing");
    let target = match isa {
        Isa::X86_64 => 0x8664,
        Isa::Aarch64 => 0xaa64,
        Isa::Riscv64 => 0x5064,
        Isa::Loongarch64 => 0x6264,
    };
    ensure!(
        u16::from_le_bytes(field(bytes, pe + 4)?) == target,
        "PE machine mismatch"
    );
    ensure!(
        u16::from_le_bytes(field(bytes, pe + 24)?) == 0x20b
            && u16::from_le_bytes(field(bytes, pe + 24 + 68)?) == 10,
        "expected EFI_APPLICATION PE32+"
    );
    Ok(())
}

pub fn wrap(slices: &BTreeMap<Isa, Vec<u8>>) -> Result<Vec<u8>> {
    encode(slices,false)
}

pub fn wrap_user(slices: &BTreeMap<Isa, Vec<u8>>) -> Result<Vec<u8>> {
    encode(slices,true)
}

fn encode(slices: &BTreeMap<Isa, Vec<u8>>,user:bool) -> Result<Vec<u8>> {
    let out=container(slices)?;
    verify_container(&out, slices,user)?;
    Ok(out)
}

pub fn wrap_rescue(slices:&BTreeMap<Isa, Vec<u8>>,abi:&[u8])->Result<Vec<u8>>{
    use glenda_module::assembly::{Contract,rescue};
    let c=Contract::parse(abi).map_err(anyhow::Error::msg)?;
    for (isa,s) in slices{rescue::validate(c,s,isa.machine()).map_err(anyhow::Error::msg)?;}
    let out=container(slices)?;
    let development=(slices.len()==1).then(||slices.keys().next().unwrap().machine());
    c.inspect(&out,development,|_|Ok(())).map_err(anyhow::Error::msg)?;
    Ok(out)
}

pub(crate) fn container(slices:&BTreeMap<Isa, Vec<u8>>)->Result<Vec<u8>>{
    ensure!(!slices.is_empty(), "no slices");
    let count = u8::try_from(slices.len())?;
    let mut out = vec![0; HEADER + RECORD * slices.len()];
    out[..4].copy_from_slice(&MAGIC.to_le_bytes());
    out[4] = 1;
    out[6] = count;
    let mut by_machine = slices.iter().collect::<Vec<_>>();
    by_machine.sort_by_key(|(isa, _)| isa.machine());
    for (i, (isa, data)) in by_machine.into_iter().enumerate() {
        let start = out
            .len()
            .checked_next_multiple_of(PAGE)
            .context("file too large")?;
        out.resize(start, 0);
        let rec = HEADER + i * RECORD;
        out[rec..rec + 2].copy_from_slice(&isa.machine().to_le_bytes());
        out[rec + 2..rec + 6].copy_from_slice(&[
            data.get(EI_OSABI).copied().context("short ELF")?,
            data.get(EI_ABIVERSION).copied().context("short ELF")?,
            2,
            1,
        ]);
        out[rec + 8..rec + 16].copy_from_slice(&(start as u64).to_le_bytes());
        out[rec + 16..rec + 24].copy_from_slice(&(data.len() as u64).to_le_bytes());
        out.extend_from_slice(data);
    }
    Ok(out)
}

#[cfg(test)]
fn verify(bytes: &[u8], expected: &BTreeMap<Isa, Vec<u8>>) -> Result<()> {
    verify_container(bytes,expected,false)
}

fn verify_container(bytes: &[u8], expected: &BTreeMap<Isa, Vec<u8>>,user:bool) -> Result<()> {
    ensure!(
        u32::from_le_bytes(field(bytes, 0)?) == MAGIC
            && field::<2>(bytes, 4)? == [1, 0]
            && bytes.get(7) == Some(&0),
        "invalid FatELF v1 header"
    );
    let n = bytes[6] as usize;
    ensure!(n == expected.len() && n > 0, "incomplete slice set");
    let mut previous = 0;
    let mut kind = None;
    let mut end = HEADER + RECORD * n;
    for i in 0..n {
        let rec = HEADER + RECORD * i;
        let machine = u16::from_le_bytes(field(bytes, rec)?);
        let (isa, slice) = expected
            .iter()
            .find(|(isa, _)| isa.machine() == machine)
            .context("unknown FatELF machine")?;
        ensure!(machine > previous, "duplicate or unordered machine");
        previous = machine;
        let off = usize::try_from(u64::from_le_bytes(field(bytes, rec + 8)?))?;
        let len = usize::try_from(u64::from_le_bytes(field(bytes, rec + 16)?))?;
        ensure!(
            off.is_multiple_of(PAGE) && off >= end,
            "overlapping or unaligned FatELF slice"
        );
        end = off.checked_add(len).context("invalid FatELF size")?;
        let data = bytes.get(off..end).context("truncated FatELF slice")?;
        ensure!(
            data == slice
                && data.len() >= 16
                && field::<6>(bytes, rec + 2)? == [data[7], data[8], 2, 1, 0, 0],
            "slice data or metadata mismatch"
        );
        let ty = u16::from_le_bytes(field(data, 16)?);
        ensure!(
            kind.replace(ty).is_none_or(|t| t == ty),
            "mixed kernel and module slices"
        );
        if user {
            glenda_module::program::Program::parse(data,isa.machine(),0x400000)
                .map_err(anyhow::Error::msg)?;
        } else if ty == ET_DYN {
            let mut pages = vec![0; glenda_module::MAX_IMAGE as usize];
            glenda_module::materialize(data, isa.machine(), 0x10000000, &mut pages)
                .map_err(anyhow::Error::msg)?;
        } else {
            kernel(data, *isa)?;
        }
    }
    ensure!(end == bytes.len(), "unexpected FatELF trailer");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Build an independent minimal ELF with one executable PT_LOAD.
    fn fixture(isa: Isa) -> Vec<u8> {
        let mut data = vec![0; PAGE * 2];
        data[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        for (off, v) in [
            (16, ET_EXEC),
            (18, isa.machine()),
            (52, 64),
            (54, 56),
            (56, 1),
        ] {
            data[off..off + 2].copy_from_slice(&v.to_le_bytes());
        }
        let va = 0xffff_ffff_8000_0000u64;
        for (off, v) in [(20, 1u32), (64, PT_LOAD), (68, 5)] {
            data[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (off, v) in [
            (24, va),
            (32, 64),
            (72, 4096),
            (80, va),
            (96, 8),
            (104, 4096),
            (112, 4096),
        ] {
            data[off..off + 8].copy_from_slice(&v.to_le_bytes());
        }
        data
    }

    #[test]
    fn rejects_wrong_architecture_and_writable_code() {
        let mut data = fixture(Isa::Riscv64);
        assert!(kernel(&data, Isa::Aarch64).is_err());
        data[68] = 7;
        assert!(kernel(&data, Isa::Riscv64).is_err());
    }

    #[test]
    fn paired_records_are_aligned_and_verified_against_elf() {
        let slices = BTreeMap::from([
            (Isa::Riscv64, fixture(Isa::Riscv64)),
            (Isa::Aarch64, fixture(Isa::Aarch64)),
        ]);
        let bytes = wrap(&slices).unwrap();
        assert_eq!(bytes[HEADER], 183);
        assert_eq!(bytes[HEADER + RECORD], 243);
        for off in [0, 4, 6, 7, 8, 12, 15, 16, 24, 32, 40, 48, PAGE + 18] {
            let mut invalid = bytes.clone();
            invalid[off] ^= 1;
            assert!(verify(&invalid, &slices).is_err(), "corruption at {off}");
        }
        assert!(verify(&bytes[..bytes.len() - 1], &slices).is_err());
    }

    #[test]
    fn three_machine_media_and_amd64_efi_are_checked() {
        let architectures = [Isa::X86_64, Isa::Aarch64, Isa::Riscv64];
        let slices = BTreeMap::from(architectures.map(|isa| (isa, fixture(isa))));
        let bytes = wrap(&slices).unwrap();
        assert_eq!(bytes[6], 3);
        for (i, isa) in architectures.into_iter().enumerate() {
            let off = HEADER + RECORD * i;
            assert_eq!(
                field::<2>(&bytes, off).unwrap(),
                isa.machine().to_le_bytes()
            );
        }
        let mut pe = [0u8; 160];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3c] = 64;
        pe[64..68].copy_from_slice(b"PE\0\0");
        pe[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        pe[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
        pe[156] = 10;
        firmware(&pe, Isa::X86_64).unwrap();
        assert!(firmware(&pe, Isa::Aarch64).is_err());
    }

    #[test]
    fn signed_module_loads_each_architecture_and_binds_all_bytes() {
        let mut slices = BTreeMap::new();
        for isa in [Isa::X86_64, Isa::Aarch64, Isa::Riscv64] {
            let mut image = fixture(isa);
            image[16..18].copy_from_slice(&ET_DYN.to_le_bytes());
            for field in [24, 80] {
                image[field..field + 8].copy_from_slice(&(PAGE as u64).to_le_bytes());
            }
            slices.insert(isa, image);
        }
        let mut fat = wrap(&slices).unwrap();
        let root = tempfile::tempdir().unwrap();
        let key = crate::approval::key(root.path()).unwrap();
        let public = hex::encode(key.verifying_key().as_bytes());
        let kernel = crate::digest(b"kernel");
        let modules = [
            serde_json::json!({"file":"m0000002.fat","name":"execution","id":2,
            "mode":"kernel","sha256":crate::digest(&fat)}),
        ];
        let signature = crate::approval::seal(&key, &kernel, &modules, None).unwrap();
        let index = serde_json::to_vec(&serde_json::json!({"version":1,"abi":1,"revision":7,
            "kernel":"kernel.fatelf","modules":modules,"sha256":kernel,"approval":signature}))
        .unwrap();
        let approval = glenda_module::Approval::verify(&index, 1, &public).unwrap();
        let mut memory = [0; PAGE * 2];
        for isa in slices.keys() {
            approval
                .load(2, &fat, isa.machine(), 0x10000000, &mut memory)
                .unwrap();
        }
        *fat.last_mut().unwrap() ^= 1;
        assert!(
            approval
                .load(2, &fat, Isa::X86_64.machine(), 0x10000000, &mut memory)
                .is_err()
        );
    }
}
