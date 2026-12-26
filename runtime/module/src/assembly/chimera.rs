//! Ordinary role-0 Chimera. Kept separate from the two rescue roles:
//! no rescue approval, fallback policy or arbitrary service can use it.
use super::*;
use elf::{ElfBytes, abi::*, endian::LittleEndian};

pub mod deployment;
pub use rescue::Layout;
fn user(c: Contract<'_>, s: &[u8], abi: TargetAbi, mut out: Option<&mut [u8]>) -> Result<Layout> {
    let d = c.details(abi, s)?;
    let desc = d.description;
    check(
        c.kind == 2
            && c.mode == 1
            && c.name == "chimera"
            && desc.required == 0
            && desc.cap_limit == 6
            && desc.role == 0
            && abi.osabi == 0
            && abi.version == 0
            && abi.flags
                == match abi.machine {
                    62 | 183 => 0,
                    243 => 1,
                    258 => 0x41,
                    _ => return Err("manager ISA"),
                },
        "manager ABI",
    )?;
    let mut lang = Reader(d.language);
    check(lang.take(4)? == b"GLC1", "manager language")?;
    let bytes = lang.u32()? as usize;
    check(
        lang.take(16)? == [0; 16]
            && lang.array::<32>()? != [0; 32]
            && lang.take(24)? == [0; 24]
            && lang.0.len() == bytes
            && lang.0.starts_with(b"LLGo/chimera/1\0user\0")
            && hash(lang.0) == desc.runtime,
        "manager runtime descriptor",
    )?;
    let elf = ElfBytes::<LittleEndian>::minimal_parse(s).map_err(|_| "manager ELF")?;
    let mut sizes = [0; 3];
    let mut count = 0;
    let mut end = 0usize;
    for ph in elf.segments().ok_or("manager segments")? {
        if ph.p_type == PT_NOTE {
            continue;
        }
        check(
            ph.p_type == PT_LOAD
                && count < 3
                && ph.p_flags == [5, 4, 6][count]
                && ph.p_vaddr == end as u64
                && ph.p_align == 16384,
            "manager segment",
        )?;
        let next = ph
            .p_vaddr
            .checked_add(ph.p_memsz)
            .and_then(|v| v.checked_next_multiple_of(16384))
            .filter(|&v| v <= 2 << 20)
            .ok_or("manager extent")? as usize;
        if let Some(ref mut memory) = out {
            let dst = memory.get_mut(end..next).ok_or("short manager memory")?;
            dst.fill(0);
            let data = elf.segment_data(&ph).map_err(|_| "manager segment data")?;
            dst[..data.len()].copy_from_slice(data);
        }
        sizes[count] = next - end;
        end = next;
        count += 1;
    }
    check(count == 3, "manager segments")?;
    let mut entries = [0; 7];
    entries[0] = elf.ehdr.e_entry as usize;
    Ok(Layout {
        rx: sizes[0],
        ro: sizes[1],
        rw: sizes[2],
        entries,
        start: d.start.offset as usize,
        metadata: d.meta.offset as usize,
        table: d.table.offset as usize,
        tls: 0,
        description: desc,
    })
}

pub fn inspect(
    c: Contract<'_>,
    file: &[u8],
    development: Option<u16>,
    machine: u16,
    mut stage: Option<&mut [u8]>,
) -> Result<Layout> {
    check(
        c.kind == 2 && c.machines().eq([62, 183, 243, 258]),
        "module machine family",
    )?;
    if c.name == "partition" {
        check(
            c.version == "0.1.0"
                && c.mode == 2
                && c.imports().len() == 0
                && c.exports().map(|e| (e.name, e.protocol)).eq([
                    ("resident", "glenda.resident.Partition@1.0.0"),
                    ("view", "glenda.chimera.View@1.0.0"),
                ]),
            "partition view identity",
        )?;
    } else {
        check(c.kind==2 && c.name=="chimera" && c.version=="1.0.0" &&
        c.machines().eq([62,183,243,258]) && c.exports().map(|e|e.name).eq(["access","agent","manager"]) &&
        c.imports().len()==2 && c.imports().enumerate().all(|(i,p)| !p.optional && p.startup &&
        matches!(p.target,Target::Service(v) if match i{
            0=>p.name=="view"&&v.selected=="glenda.chimera.View@1.0.0"&&v.rights=="reader"&&v.methods().eq([1,2,3]),
            1=>p.name=="workers"&&v.selected=="glenda.execution.hosted.Workers@1.0.0"&&v.rights=="dispatch"&&v.methods().eq(1..=14),
            _=>false
        })),"manager service identity")?;
    }
    let mut selected = None;
    let all = [62, 183, 243, 258];
    let machines = if let Some(ref dev) = development {
        check(*dev == machine, "development manager machine")?;
        core::slice::from_ref(dev)
    } else {
        &all[..]
    };
    image::fat(file, machines.iter().copied(), |abi, s| {
        let memory = if abi.machine == machine {
            stage.take()
        } else {
            None
        };
        let l = if c.mode == 2 {
            rescue::relocate::manager(c, s, abi.machine, memory)?
        } else {
            user(c, s, abi, memory)?
        };
        if abi.machine == machine {
            selected = Some(l);
        }
        Ok(())
    })?;
    selected.ok_or("missing manager target")
}
