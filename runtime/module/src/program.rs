//! Freestanding native user images. Validate a complete set of disjoint
//! load segments before committing any user mapping or running constructors.
use super::{Result, PAGE, word};
use arrayvec::ArrayVec;
use elf::{ElfBytes, abi::*, endian::LittleEndian, file::Class};

#[derive(Clone,Copy)]
pub struct Load<'a> {
    pub va:u64,
    pub bytes:u64,
    pub data:&'a [u8],
    pub rights:u32,
}

pub struct Program<'a> {
    pub loads:ArrayVec<Load<'a>,16>,
    pub entry:u64,
    pub bias:u64,
    pub phdr:u64,
    pub phnum:u16,
    pub interpreter:Option<&'a [u8]>,
    dynamic:Option<&'a [u8]>,
    machine:u16,
}

impl<'a> Program<'a> {
    pub fn parse(bytes:&'a [u8], machine:u16, bias:u64)->Result<Self> {
        let file=ElfBytes::<LittleEndian>::minimal_parse(bytes).map_err(|_|"invalid user ELF")?;
        let h=file.ehdr;
        if h.class!=Class::ELF64 || h.version!=1 || h.e_machine!=machine
            || !matches!(h.e_type,ET_EXEC | ET_DYN) || !(1..=64).contains(&h.e_phnum)
            || h.e_phentsize!=56 || h.osabi!=0 || h.abiversion!=0 {
            return Err("incompatible native ELF");
        }
        let bias=if h.e_type==ET_EXEC {0} else {bias};
        let entry=bias.checked_add(h.e_entry).ok_or("entry overflow")?;
        let mut image=Self{loads:ArrayVec::new(),entry,bias,phdr:0,phnum:h.e_phnum,
            interpreter:None,dynamic:None,machine};
        let programs=file.segments().ok_or("empty native image")?;
        let mut executable=false;
        for i in 0..h.e_phnum as usize {
            let p=programs.get(i).map_err(|_|"program header")?;
            if !matches!(p.p_type,PT_INTERP | PT_DYNAMIC | PT_LOAD | PT_GNU_STACK) {continue;}
            let data=file.segment_data(&p).map_err(|_|"user segment bounds")?;
            match p.p_type {
                PT_GNU_STACK if p.p_flags&PF_X != 0 => return Err("executable native stack"),
                PT_INTERP => {
                    let path=data.strip_suffix(&[0]).ok_or("missing interpreter NUL")?;
                    if !path.starts_with(b"/lib/") || path.contains(&0) || image.interpreter.replace(path).is_some() {
                        return Err("invalid interpreter");
                    }
                }
                PT_DYNAMIC => if image.dynamic.replace(data).is_some(){return Err("duplicate dynamic section");},
                PT_LOAD if p.p_memsz!=0=>{
                    let va=bias.checked_add(p.p_vaddr).ok_or("user segment bias")?;
                    let end=va.checked_add(p.p_memsz).and_then(|v|v.checked_next_multiple_of(PAGE)).ok_or("user segment length")?;
                    if p.p_filesz>p.p_memsz || !matches!(p.p_flags,4..=6)
                        || !p.p_align.is_power_of_two() || va%p.p_align!=p.p_offset%p.p_align
                        || va%PAGE!=p.p_offset%PAGE || va<PAGE || end>1<<38
                        || image.loads.iter().any(|s|va/PAGE*PAGE<s.va+s.bytes && s.va<end)
                    {return Err("invalid native load segment");}
                    let rights=1|(p.p_flags&PF_W)|((p.p_flags&PF_X)<<2);
                    executable|=rights==5 && (va..va+p.p_filesz).contains(&entry);
                    if p.p_offset<=h.e_phoff && h.e_phoff+u64::from(h.e_phnum)*56<=p.p_offset+p.p_filesz {
                        image.phdr=va+(h.e_phoff-p.p_offset);
                    }
                    image.loads.try_push(Load{va,bytes:p.p_memsz,data,rights}).map_err(|_|"too many native segments")?;
                }
                _=>(),
            }
        }
        if !executable && (h.e_type==ET_EXEC || h.e_entry!=0 || image.interpreter.is_some()) {
            return Err("native entry is not executable");
        }
        Ok(image)
    }

    /// Only the interpreter needs bootstrap relocations. Its symbolic
    /// bindings and all other objects are handled by the user dynamic linker.
    pub fn relatives(&self, mut write:impl FnMut(u64,u64)->Result<()>)->Result<()> {
        let dynamic=self.dynamic.ok_or("missing interpreter dynamic section")?;
        let (mut base,mut bytes,mut ent)=(None,None,None);
        let mut end=false;
        for item in dynamic.chunks_exact(16) {
            let tag=word(&item[..8]) as i64;
            let slot=match tag {
                DT_NULL=>{end=true;break;}
                DT_RELA=>&mut base,
                DT_RELASZ=>&mut bytes,
                DT_RELAENT=>&mut ent,
                DT_TEXTREL|DT_REL=>return Err("unsupported interpreter relocation"),
                _=>continue,
            };
            if slot.replace(word(&item[8..])).is_some() {return Err("duplicate relocation field");}
        }
        if !end {return Err("unterminated interpreter dynamic section");}
        if (base,bytes,ent)==(None,None,None) {return Ok(());}
        let (Some(base),Some(bytes),Some(24))=(base,bytes,ent) else {return Err("interpreter RELA table");};
        let start=base.checked_add(self.bias).ok_or("interpreter RELA overflow")?;
        let segment=self.loads.iter().find(|s|s.va<=start && start.checked_add(bytes).is_some_and(|e|e<=s.va+s.data.len() as u64))
            .ok_or("interpreter RELA extent")?;
        let offset=(start-segment.va) as usize;
        let table=&segment.data[offset..offset+bytes as usize];
        if !bytes.is_multiple_of(24) {return Err("unaligned interpreter RELA table");}
        let kind=match self.machine {
            EM_AARCH64=>1027,EM_X86_64=>8,EM_LOONGARCH|EM_RISCV=>3,_=>return Err("relocation machine")
        };
        for r in table.chunks_exact(24) {
            if word(&r[8..16])!=kind {continue;}
            let addr=self.bias.checked_add(word(&r[..8])).ok_or("interpreter fixup address")?;
            let value=self.bias.checked_add_signed(word(&r[16..]) as i64).ok_or("interpreter addend")?;
            if !addr.is_multiple_of(8) || !self.loads.iter().any(|s|s.rights==3 && addr>=s.va && addr.checked_add(8).is_some_and(|e|e<=s.va+s.bytes)) {
                return Err("interpreter relocation outside writable data");
            }
            write(addr,value)?;
        }
        Ok(())
    }
}

/// Resolve a build-marked continuation in the validated program or interpreter.
/// Only globally exported, defined functions in an executable file range
/// can be used as supervisor-selected thread and signal entry points.
impl Program<'_> {
    pub fn exported_entry(&self,bytes:&[u8],name:&str)->Result<u64>{
        self.entry_symbol(bytes,name,false)
    }

    /// Signed static musl deployments keep their two continuation symbols
    /// in .symtab. A plain static image never opts in through its symbols.
    pub fn static_musl(&self,bytes:&[u8])->Result<(u64,u64)> {
        let elf=ElfBytes::<LittleEndian>::minimal_parse(bytes).map_err(|_|"invalid static ELF")?;
        if elf.ehdr.e_type!=ET_EXEC || self.interpreter.is_some() || self.dynamic.is_some()
            || self.bias!=0 || self.phdr.checked_sub(0x400000)!=Some(elf.ehdr.e_phoff) {
            return Err("invalid static musl layout");
        }
        let mut tls=false;
        for p in elf.segments().ok_or("missing static segments")? {
            match p.p_type {
                PT_PHDR if p.p_vaddr!=self.phdr => return Err("invalid static PHDR"),
                PT_TLS => {
                    if tls || p.p_filesz>p.p_memsz || p.p_memsz>1<<20 || !p.p_align.is_power_of_two()
                        || p.p_align>1<<20 || p.p_vaddr%p.p_align!=p.p_offset%p.p_align {
                        return Err("invalid static TLS");
                    }
                    tls=true;
                    let data=elf.segment_data(&p).map_err(|_|"invalid static TLS extent")?;
                    if !data.is_empty() && !self.loads.iter().any(|s|
                        p.p_vaddr>=s.va && p.p_vaddr-s.va<=s.data.len() as u64
                        && s.data[(p.p_vaddr-s.va) as usize..].as_ptr()==data.as_ptr()
                        && data.len()<=s.data.len()-(p.p_vaddr-s.va) as usize) {
                        return Err("unmapped static TLS template");
                    }
                }
                _=>(),
            }
        }
        let thread=self.entry_symbol(bytes,"__glenda_thread_start",true)?;
        let signal=self.entry_symbol(bytes,"__glenda_signal_start",true)?;
        if thread==signal {return Err("duplicate static continuation");}
        Ok((thread,signal))
    }

    /// Only the signed static Go SMP profile uses this runtime trampoline.
    pub fn static_go_thread(&self,bytes:&[u8])->Result<u64> {
        let elf=ElfBytes::<LittleEndian>::minimal_parse(bytes).map_err(|_|"invalid static ELF")?;
        if elf.ehdr.e_type!=ET_EXEC || self.interpreter.is_some() || self.dynamic.is_some()
            || self.bias!=0 {
            return Err("invalid static Go layout");
        }
        let thread=self.entry_symbol(bytes,"__glenda_go_thread_start",true)?;
        if thread==self.entry {return Err("duplicate static Go continuation");}
        Ok(thread)
    }

    fn entry_symbol(&self,bytes:&[u8],name:&str,ordinary:bool)->Result<u64>{
        let elf=ElfBytes::<LittleEndian>::minimal_parse(bytes).map_err(|_|"invalid entry ELF")?;
        let table=if ordinary {elf.symbol_table()} else {elf.dynamic_symbol_table()};
        let (symbols,strings)=table.map_err(|_|"entry symbols")?.ok_or("missing entry symbols")?;
        let mut found=None;
        for sym in symbols {
            if sym.is_undefined() || sym.st_symtype()!=STT_FUNC || sym.st_bind()!=STB_GLOBAL
                || sym.st_vis()!=STV_DEFAULT || strings.get(sym.st_name as usize).ok()!=Some(name) {continue;}
            let pc=self.bias.checked_add(sym.st_value).ok_or("interpreter symbol overflow")?;
            if found.replace(pc).is_some() || !self.loads.iter().any(|s|
                s.rights==5 && s.va<=pc && pc<s.va+s.data.len() as u64) {
                return Err("invalid interpreter function");
            }
        }
        found.ok_or(if ordinary {"missing static continuation"} else {"missing interpreter function"})
    }
}
