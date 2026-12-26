//! Translate a linked LoongArch position-independent loader to PE32+.
//! The linker script assigns final RVAs. Carry over only named payload
//! sections and translate resolved ELF relative pointers to DIR64 fixups.
use anyhow::{Context, Result, ensure};
use elf::{ElfBytes, abi, endian::LittleEndian};
use std::collections::BTreeMap;

fn put<const N: usize>(out: &mut [u8], offset: usize, bytes: [u8; N]) {
    out[offset..offset + N].copy_from_slice(&bytes)
}

pub fn convert(bytes: &[u8]) -> Result<Vec<u8>> {
    let elf = ElfBytes::<LittleEndian>::minimal_parse(bytes)?;
    ensure!(
        elf.ehdr.e_machine == abi::EM_LOONGARCH
            && elf.ehdr.e_type == abi::ET_DYN
            && elf.ehdr.e_entry == 0x1000,
        "unexpected LoongArch EFI profile"
    );
    let mut out = vec![0; 4096];
    let pe = 0x80;
    let opt = pe + 24;
    let mut section = opt + 240;
    put(&mut out, 0, *b"MZ");
    put(&mut out, 60, (pe as u32).to_le_bytes());
    put(&mut out, pe, *b"PE\0\0");
    put(&mut out, pe + 4, 0x6264u16.to_le_bytes());
    put(&mut out, pe + 6, 4u16.to_le_bytes());
    put(&mut out, pe + 20, 240u16.to_le_bytes());
    put(&mut out, pe + 22, 0x22u16.to_le_bytes());
    put(&mut out, opt, 0x20bu16.to_le_bytes());
    for offset in [16, 20, 32, 36, 60] {
        put(&mut out, opt + offset, 4096u32.to_le_bytes());
    }
    put(&mut out, opt + 68, 10u16.to_le_bytes());
    put(&mut out, opt + 108, 16u32.to_le_bytes());
    let mut add = |out: &mut Vec<u8>, name: &str, flags: u32, data: &[u8]| -> Result<()> {
        let base = u32::try_from(out.len())?;
        let len = u32::try_from(data.len())?;
        ensure!((1..=16 << 20).contains(&len), "bad EFI section size");
        let aligned = len.next_multiple_of(4096);
        out[section..section + name.len()].copy_from_slice(name.as_bytes());
        for (off, val) in [(8, len), (12, base), (16, aligned), (20, base), (36, flags)] {
            put(out, section + off, val.to_le_bytes());
        }
        section += 40;
        out.extend_from_slice(data);
        out.resize((base + aligned) as usize, 0);
        Ok(())
    };
    let mut ro = 0;
    for (name, flags) in [
        (".text", 0x60000020),
        (".rodata", 0x40000040),
        (".data", 0xc0000040),
    ] {
        let sh = elf
            .section_header_by_name(name)?
            .context("missing EFI section")?;
        ensure!(
            sh.sh_addr == out.len() as u64 && sh.sh_type == abi::SHT_PROGBITS,
            "EFI RVA mismatch"
        );
        if name == ".rodata" {
            ro = out.len();
        }
        add(&mut out, name, flags, elf.section_data(&sh)?.0)?;
    }
    let mut blocks = BTreeMap::<u32, Vec<u16>>::new();
    let sh = elf
        .section_header_by_name(".rela.dyn")?
        .context("missing EFI relocations")?;
    let records = elf.section_data(&sh)?.0;
    ensure!(records.len().is_multiple_of(24), "bad RELA length");
    for row in records.as_chunks::<24>().0 {
        let at = u64::from_le_bytes(row[..8].try_into()?) as usize;
        let kind = u64::from_le_bytes(row[8..16].try_into()?);
        let value = u64::from_le_bytes(row[16..].try_into()?);
        ensure!(
            kind == 3
                && at.is_multiple_of(8)
                && (ro..out.len()).contains(&at)
                && (4096..out.len() as u64).contains(&value),
            "invalid EFI RELATIVE"
        );
        put(&mut out, at, value.to_le_bytes());
        blocks
            .entry(at as u32 & !4095)
            .or_default()
            .push(0xa000 | (at as u16 & 4095));
    }
    let mut fixups = Vec::new();
    for (page, mut entries) in blocks {
        entries.sort_unstable();
        ensure!(
            entries.windows(2).all(|w| w[0] != w[1]),
            "duplicate relocation"
        );
        if entries.len() % 2 != 0 {
            entries.push(0);
        }
        fixups.extend(page.to_le_bytes());
        fixups.extend((8 + 2 * entries.len() as u32).to_le_bytes());
        for entry in entries {
            fixups.extend(entry.to_le_bytes());
        }
    }
    let rva = out.len() as u32;
    put(&mut out, opt + 152, rva.to_le_bytes());
    put(&mut out, opt + 156, (fixups.len() as u32).to_le_bytes());
    add(&mut out, ".reloc", 0x42000040, &fixups)?;
    let size = out.len() as u32;
    put(&mut out, opt + 4, (ro as u32 - 4096).to_le_bytes());
    put(&mut out, opt + 8, (size - ro as u32).to_le_bytes());
    put(&mut out, opt + 56, size.to_le_bytes());
    Ok(out)
}
