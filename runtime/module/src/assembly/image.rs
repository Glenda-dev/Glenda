//! Structural identity, not relocation or language admission. Walk *all*
//! declared slices, validate the GMD1 coordinates and GMM1 reservations.
use super::*;
use elf::{ElfBytes, abi::*, endian::LittleEndian};

#[derive(Clone, Copy, Debug)]
pub struct TargetAbi {
    pub machine: u16,
    pub osabi: u8,
    pub version: u8,
    pub flags: u32,
}

pub(super) fn fat<'a>(
    bytes: &'a [u8],
    expected: impl ExactSizeIterator<Item = u16>,
    mut inspect: impl FnMut(TargetAbi, &'a [u8]) -> Result<()>,
) -> Result<()> {
    let mut r = Reader(bytes);
    check(
        r.u32()? == 0x1f0e70fa
            && r.u16()? == 1
            && r.u8()? as usize == expected.len()
            && r.u8()? == 0,
        "FatELF header or slice count",
    )?;
    let mut end = 8 + expected.len() * 24;
    for m in expected {
        check(r.u16()? == m && machine(m), "undeclared slice")?;
        let osabi = r.u8()?;
        let version = r.u8()?;
        check(r.u32()? == 0x102, "FatELF class or reserved bytes")?;
        let off = usize::try_from(r.u64()?).map_err(|_| "offset overflow")?;
        let len = usize::try_from(r.u64()?).map_err(|_| "length overflow")?;
        check(
            off % 4096 == 0
                && bytes
                    .get(end..off)
                    .is_some_and(|v| v.iter().all(|&b| b == 0)),
            "overlapping, unaligned or dirty FatELF gap",
        )?;
        end = off.checked_add(len).ok_or("slice overflow")?;
        let s = bytes
            .get(off..end)
            .filter(|v| v.len() >= 64)
            .ok_or("short ELF")?;
        check(
            s[..9] == [127, b'E', b'L', b'F', 2, 1, 1, osabi, version]
                && s[18..20] == m.to_le_bytes()
                && s[20..24] == 1u32.to_le_bytes()
                && s[52..54] == [64, 0],
            "ELF identity",
        )?;
        let flags = u32::from_le_bytes(s[48..52].try_into().unwrap());
        inspect(
            TargetAbi {
                machine: m,
                osabi,
                version,
                flags,
            },
            s,
        )?;
    }
    check(end == bytes.len(), "FatELF trailer")
}

pub fn inspect_kernel(
    bytes: &[u8],
    development: Option<u16>,
    mut check_slice: impl FnMut(TargetAbi, &[u8]) -> Result<()>,
) -> Result<()> {
    let targets = if let Some(ref m) = development {
        core::slice::from_ref(m)
    } else {
        &[62, 183, 243, 258][..]
    };
    fat(bytes, targets.iter().copied(), |abi, s| {
        check(s[16..18] == ET_EXEC.to_le_bytes(), "kernel ELF type")?;
        check_slice(abi, s)
    })
}

#[derive(Debug, Clone, Copy)]
pub struct Description {
    pub abi: TargetAbi,
    pub required: u64,
    pub runtime: Hash,
    pub role: u32,
    pub cap_limit: u32,
    pub language: Hash,
}
impl Contract<'_> {
    pub fn inspect(
        &self,
        bytes: &[u8],
        development: Option<u16>,
        mut verify: impl FnMut(Description) -> Result<()>,
    ) -> Result<()> {
        let validate = |abi, s: &[u8]| verify(self.describe(abi, s)?);
        if let Some(machine) = development {
            check(
                self.machines().any(|m| m == machine),
                "unsupported development target",
            )?;
            fat(bytes, [machine].into_iter(), validate)
        } else {
            check(self.machines().len() > 1, "single slice production module")?;
            fat(bytes, self.machines(), validate)
        }
    }
    fn describe(&self, abi: TargetAbi, s: &[u8]) -> Result<Description> {
        Ok(self.details(abi, s)?.description)
    }
    pub(super) fn details<'a>(&self, abi:TargetAbi,s:&'a [u8])->Result<Details<'a>> {
        let elf = ElfBytes::<LittleEndian>::minimal_parse(s).map_err(|_| "module ELF")?;
        let kernel = self.mode == 2;
        let h = &elf.ehdr;
        let mut note = None;
        if kernel {
            check(
                h.e_type == ET_REL
                    && h.e_phoff == 0
                    && h.e_phnum == 0
                    && h.e_entry == 0
                    && h.e_shnum > 0
                    && h.e_shstrndx < SHN_LORESERVE,
                "kernel module requires ET_REL",
            )?;
            let (sections, names) = elf
                .section_headers_with_strtab()
                .map_err(|_| "section names")?;
            let names = names.ok_or("missing section names")?;
            let mut symbols = 0;
            for sh in sections.ok_or("sections")? {
                let name = names.get(sh.sh_name as usize).map_err(|_| "section name")?;
                if sh.sh_type == SHT_SYMTAB {
                    symbols += 1;
                }
                if name == ".note.glenda" {
                    check(
                        note.is_none()
                            && sh.sh_type == SHT_NOTE
                            && sh.sh_addralign == 8
                            && sh.sh_offset % 8 == 0,
                        "duplicate or unaligned module NOTE",
                    )?;
                    note = Some(range(s, sh.sh_offset, sh.sh_size)?);
                } else if sh.sh_type == SHT_NOTE {
                    check(
                        !range(s, sh.sh_offset, sh.sh_size)?
                            .windows(7)
                            .any(|v| v == b"Glenda\0"),
                        "conflicting module NOTE",
                    )?;
                }
                check(
                    sh.sh_type != SHT_GROUP && sh.sh_flags & 0x600 == 0,
                    "COMDAT or dynamic TLS",
                )?;
                if sh.sh_flags & 2 != 0 {
                    check(
                        sh.sh_flags & 5 != 5
                            && (sh.sh_type == SHT_PROGBITS
                                || (sh.sh_type == SHT_NOBITS && sh.sh_flags & 5 == 1)),
                        "invalid allocated section",
                    )?;
                }
            }
            check(symbols == 1, "kernel symbol table")?;
        } else {
            check(h.e_type == ET_DYN, "user module requires ET_DYN")?;
            let mut groups = 0;
            let mut end = 0;
            for ph in elf.segments().ok_or("user segments")? {
                let data = range(s, ph.p_offset, ph.p_filesz)?;
                match ph.p_type {
                    PT_NOTE => {
                        check(
                            note.is_none() && ph.p_align == 8 && ph.p_offset % 8 == 0,
                            "noncanonical user NOTE",
                        )?;
                        note = Some(data);
                    }
                    PT_LOAD => {
                        let page = if abi.machine == 258 { 16384 } else { 4096 };
                        check(
                            ph.p_filesz <= ph.p_memsz
                                && ph.p_memsz > 0
                                && ph.p_align.is_power_of_two()
                                && ph.p_align >= page
                                && ph.p_vaddr % ph.p_align == ph.p_offset % ph.p_align
                                && ph.p_vaddr & !(page - 1) >= end
                                && matches!(ph.p_flags, 4..=6),
                            "user load segment",
                        )?;
                        groups |= 1 << ph.p_flags;
                        end = ph
                            .p_vaddr
                            .checked_add(ph.p_memsz)
                            .and_then(|v| v.checked_next_multiple_of(page))
                            .ok_or("segment overflow")?;
                    }
                    PT_GNU_STACK if ph.p_flags & PF_X == 0 => (),
                    PT_PHDR | PT_DYNAMIC | PT_TLS => (),
                    _ => return Err("unsupported program header"),
                }
            }
            check(groups == 0x70, "missing RX/R/RW group")?;
        }
        let mut area = Reader(note.ok_or("missing Glenda NOTE")?);
        check(area.u32()? == 7, "NOTE namesz")?;
        let n = area.u32()? as usize;
        check(
            area.u32()? == 1 && area.take(12)? == b"Glenda\0\0\0\0\0\0",
            "NOTE type or name",
        )?;
        let mut r = Reader(area.take(n)?);
        check(
            area.0.len() == (8 - n % 8) % 8 && area.0.iter().all(|&b| b == 0),
            "NOTE padding or duplicates",
        )?;
        r.header(b"GMD1")?;
        check(
            r.u16()? == abi.machine && r.u8()? == self.kind && r.u8()? == self.mode,
            "NOTE machine, kind or mode",
        )?;
        let required = r.u64()?;
        check(
            required >> 13 == 0 && r.array::<32>()? == self.digest(),
            "NOTE feature or contract mismatch",
        )?;
        let runtime = r.array()?;
        let entry = r.loc()?;
        let section = r.u32()?;
        let size = r.u32()? as u64;
        let meta = Loc {
            section,
            offset: r.u64()?,
        };
        let name = r.u16()? as usize;
        let version = r.u16()? as usize;
        check(
            r.u32()? == 0
                && r.take(name)? == self.name.as_bytes()
                && r.take(version)? == self.version.as_bytes()
                && r.0.is_empty(),
            "NOTE package mismatch",
        )?;
        let data = |loc: Loc, len: u64, code: bool| -> Result<&[u8]> {
            check((loc.section != 0) == kernel, "bad NOTE coordinate system")?;
            if kernel {
                let sh = elf
                    .section_headers()
                    .ok_or("sections")?
                    .get(loc.section as usize)
                    .map_err(|_| "section index")?;
                check(
                    sh.sh_type == SHT_PROGBITS && sh.sh_flags & 7 == if code { 6 } else { 2 },
                    "section permissions",
                )?;
                range(range(s, sh.sh_offset, sh.sh_size)?, loc.offset, len)
            } else {
                for ph in elf.segments().ok_or("segments")? {
                    if ph.p_type == PT_LOAD
                        && ph.p_flags == if code { 5 } else { 4 }
                        && loc.offset >= ph.p_vaddr
                        && let Ok(v) = range(
                            range(s, ph.p_offset, ph.p_filesz)?,
                            loc.offset - ph.p_vaddr,
                            len,
                        )
                    {
                        return Ok(v);
                    }
                }
                Err("address outside file-backed segment")
            }
        };
        let instruction = |loc: Loc| {
            let width = match abi.machine {
                62 => 1,
                243 => 2,
                _ => 4,
            };
            check(loc.offset % width == 0, "instruction alignment")?;
            data(loc, width, true).map(|_| ())
        };
        check(kernel || h.e_entry == entry.offset, "user entry mismatch")?;
        instruction(entry)?;
        let mut block = Reader(data(meta, size, false)?);
        block.header(b"GMM1")?;
        let cap_limit = block.u32()?;
        let start = block.loc()?;
        let tls = block.loc()?;
        let init = block.u32()?;
        let slot = block.u32()?;
        let align = block.u32()?;
        let hooks = block.u32()?;
        let len = block.u32()?;
        let role = block.u32()?;
        let table = block.loc()?;
        check(
            len > 0 && role <= 2 && hooks == if kernel { 5 } else { 0 },
            "metadata role or size",
        )?;
        let start_len = 80 + 32 * u64::from(cap_limit);
        check(
            start.offset % 8 == 0
                && start.disjoint(start_len, meta, size)
                && data(start, start_len, false)?.iter().all(|&b| b == 0),
            "invalid GMS1 reservation",
        )?;
        if kernel {
            check(
                table.empty()
                    && slot != 0
                    && slot >= init
                    && align.is_power_of_two()
                    && slot % align == 0
                    && (init == 0) == tls.empty(),
                "kernel slots",
            )?;
            if init != 0 {
                data(tls, init.into(), false)?;
            }
        } else {
            check(
                init | slot | align | role == 0 && tls.empty() && !table.empty(),
                "user metadata",
            )?;
            let mut ght = Reader(data(table, 48, false)?);
            check(ght.take(4)? == b"GHT1" && ght.u32()? == 1, "local table")?;
            let total = ght.u32()? as u64;
            check(
                total == 48 + 8 * ght.u32()? as u64
                    && ght.array::<32>()? == runtime
                    && start.disjoint(start_len, table, total)
                    && table.disjoint(total, meta, size),
                "local table collision or runtime",
            )?;
            data(table, total, false)?;
        }
        let mut entries=[entry;6];
        for code in entries[1..].iter_mut().take(hooks as usize) {
            *code=block.loc()?;
            instruction(*code)?;
        }
        check(block.0.len() == len as usize, "language block length")?;
        Ok(Details{entries,start,meta,table,slot,align,init,language:block.0,description: Description {
            abi,
            required,
            runtime,
            role,
            cap_limit,
            language: hash(block.0),
        }})
    }
}
#[derive(Clone, Copy)]
pub(super) struct Loc {
    pub section: u32,
    pub offset: u64,
}
impl Loc {
    fn empty(self) -> bool {
        self.section == 0 && self.offset == 0
    }
    fn disjoint(self, len: u64, other: Self, size: u64) -> bool {
        self.section != other.section
            || self
                .offset
                .checked_add(len)
                .is_some_and(|v| v <= other.offset)
            || other
                .offset
                .checked_add(size)
                .is_some_and(|v| v <= self.offset)
    }
}
impl Reader<'_> {
    pub(super) fn loc(&mut self) -> Result<Loc> {
        let section = self.u32()?;
        check(self.u32()? == 0, "nonzero Loc padding")?;
        Ok(Loc {
            section,
            offset: self.u64()?,
        })
    }
}
fn range(s: &[u8], off: u64, len: u64) -> Result<&[u8]> {
    let end = off.checked_add(len).ok_or("extent overflow")?;
    s.get(usize::try_from(off).map_err(|_| "offset")?..usize::try_from(end).map_err(|_| "length")?)
        .ok_or("truncated extent")
}

pub(super) struct Details<'a>{
 pub description:Description,
 pub entries:[Loc;6],
 pub start:Loc,
 pub meta:Loc,
 pub table:Loc,
 pub init:u32,pub slot:u32,pub align:u32,
 pub language:&'a [u8],
}
