//! Validate the container and all program headers before allocating the image.

use crate::memory::{EXECUTE, READ, WRITE};
use crate::{FIRST_PC, IMAGE, PAGE, Result, WORKSPACE, pages};
use arrayvec::ArrayVec;
use elf::{ElfBytes, abi, endian::LittleEndian, file::Class};

#[derive(Debug)]
pub struct Segment<'a> {
    pub offset: u64,
    pub size: u64,
    pub permissions: u32,
    data: &'a [u8],
}

#[derive(Debug)]
pub struct Image<'a> {
    pub entry: u64,
    pub size: u64,
    pub segments: ArrayVec<Segment<'a>, 32>,
}

// An explicit boot profile keeps parsing bounded without a firmware heap.
// A combined ESP must pass internal identity and extent checks on every slice.
pub(crate) fn select(bytes: &[u8], machine: u16, kind: u16) -> Result<ElfBytes<'_, LittleEndian>> {
    let header = bytes.get(..8).ok_or("short FatELF")?;
    if header[..6] != [0xfa, 0x70, 0x0e, 0x1f, 1, 0]
        || !(1..=4).contains(&header[6])
        || header[7] != 0
    {
        return Err("bad FatELF header");
    }
    let mut end = 8 + usize::from(header[6]) * 24;
    let (records, _) = bytes
        .get(8..end)
        .ok_or("short FatELF record table")?
        .as_chunks::<24>();
    let mut selected = None;
    let mut previous = 0;
    for rec in records {
        let word = |b: &[u8]| u64::from_le_bytes(bytemuck::pod_read_unaligned(b)) as usize;
        let start = word(&rec[8..16]);
        let size = word(&rec[16..24]);
        let isa = u16::from_le_bytes([rec[0], rec[1]]);
        if !matches!(
            isa,
            abi::EM_X86_64 | abi::EM_AARCH64 | abi::EM_RISCV | abi::EM_LOONGARCH
        ) || isa <= previous
            || start < end
            || !start.is_multiple_of(PAGE as usize)
            || rec[4..8] != [2, 1, 0, 0]
        {
            return Err("invalid FatELF record");
        }
        previous = isa;
        end = start.checked_add(size).ok_or("FatELF offset overflow")?;
        let data = bytes.get(start..end).ok_or("FatELF slice exceeds file")?;
        let elf = ElfBytes::<LittleEndian>::minimal_parse(data).map_err(|_| "invalid ELF")?;
        let h = elf.ehdr;
        // The C++ linker can mark a freestanding shared object as GNU. Its
        // OSABI is part of the container identity, not a Linux ABI request.
        let valid_osabi =
            h.osabi == abi::ELFOSABI_NONE || (kind == abi::ET_DYN && h.osabi == abi::ELFOSABI_GNU);
        if h.class != Class::ELF64
            || h.e_type != kind
            || !valid_osabi
            || h.abiversion != 0
            || h.version != 1
            || h.e_ehsize != 64
            || h.e_phentsize != 56
            || h.e_machine != isa
            || h.osabi != rec[2]
            || h.abiversion != rec[3]
        {
            return Err("FatELF and ELF disagree");
        }
        if h.e_machine == machine {
            selected = Some(elf);
        }
    }
    if end != bytes.len() {
        return Err("trailing bytes after FatELF slices");
    }
    selected.ok_or("no matching ELF slice")
}

impl<'a> Image<'a> {
    pub fn parse(bytes: &'a [u8], machine: u16) -> Result<Self> {
        let elf = select(bytes, machine, abi::ET_EXEC)?;
        let header = elf.ehdr;
        if !header.e_entry.is_multiple_of(match machine {
            abi::EM_X86_64 => 1,
            abi::EM_RISCV => 2,
            _ => 4,
        }) {
            return Err("unexpected kernel ELF profile");
        }
        let ph = elf.segments().ok_or("no kernel segments")?;
        let mut loaded = Self {
            entry: header.e_entry,
            size: 0,
            segments: ArrayVec::new(),
        };
        for index in 0..ph.len() {
            let segment = ph.get(index).map_err(|_| "invalid program header")?;
            match segment.p_type {
                abi::PT_INTERP | abi::PT_DYNAMIC => return Err("kernel requires relocation"),
                abi::PT_LOAD => (),
                _ => continue,
            }
            if segment.p_filesz > segment.p_memsz
                || segment.p_memsz == 0
                || !matches!(segment.p_flags, 4..=6)
                || !segment.p_align.is_power_of_two()
                || segment.p_vaddr % segment.p_align != segment.p_offset % segment.p_align
                || !segment.p_vaddr.is_multiple_of(PAGE)
                || !segment.p_offset.is_multiple_of(PAGE)
            {
                return Err("invalid kernel segment permissions, size or alignment");
            }
            let offset = segment
                .p_vaddr
                .checked_sub(IMAGE)
                .ok_or("low kernel segment")?;
            let size = pages(segment.p_memsz)?;
            let limit = offset.checked_add(size).ok_or("kernel segment overflow")?;
            if offset < loaded.size || limit > WORKSPACE - IMAGE {
                return Err("overlapping or oversized kernel segment");
            }
            let data = elf
                .segment_data(&segment)
                .map_err(|_| "truncated kernel segment")?;
            let permissions = match segment.p_flags {
                5 => READ | EXECUTE,
                6 => READ | WRITE,
                _ => READ,
            };
            loaded
                .segments
                .try_push(Segment {
                    offset,
                    size,
                    permissions,
                    data,
                })
                .map_err(|_| "too many kernel segments")?;
            loaded.size = limit;
        }
        for pc in [loaded.entry, FIRST_PC] {
            if !loaded.segments.iter().any(|seg| {
                let start = IMAGE + seg.offset;
                seg.permissions & EXECUTE != 0
                    && pc >= start
                    && pc
                        .checked_add(4)
                        .is_some_and(|end| end <= start + seg.data.len() as u64)
            }) {
                return Err("entry outside file-backed executable segment");
            }
        }
        Ok(loaded)
    }

    pub fn load(&self, dest: &mut [u8]) -> Result<()> {
        if dest.len() as u64 != self.size {
            return Err("incorrect image allocation");
        }
        dest.fill(0);
        for seg in &self.segments {
            let at = seg.offset as usize;
            let bytes = dest
                .get_mut(at..)
                .and_then(|buf| buf.get_mut(..seg.data.len()))
                .ok_or("invalid load destination")?;
            bytes.copy_from_slice(seg.data);
        }
        Ok(())
    }
}
