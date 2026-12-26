//! Only the instruction sequences produced by the fixed-stack profile are
//! admitted. Calculate every patch first. No writable executable mapping.
use super::*;
use elf::{abi::*,endian::LittleEndian,ElfBytes};
const PAGE:usize=4096;
const LIMIT:usize=2<<20;
#[derive(Clone,Copy,Debug)]
pub struct Layout{
    pub rx:usize,pub ro:usize,pub rw:usize,
    pub entries:[usize;7],pub start:usize,pub metadata:usize,pub table:usize,pub tls:usize,
    pub description:Description,
}
#[derive(Clone,Copy,Default)]
struct Patch{offset:usize,bits:u32}
// A RISC-V CALL needs two independent 32-bit writes. Keep the small
// resident profile while allowing the ordinary service its own bound.
// RISC-V Workers has 45 CALL_PLT pairs and 20 address patches.
const RESIDENT_PATCHES:usize=128;
const SERVICE_PATCHES:usize=192;
struct Plan<const N:usize>{
    sections:[usize;64],
    patches:[Patch;N],
    n:usize,
}
impl<const N:usize> Plan<N> {
 fn new()->Self{Self{sections:[0;64],patches:[Patch::default();N],n:0}}
 fn patch(&mut self,offset:usize,bits:u32)->Result<()>{
   check(self.n<self.patches.len() && self.patches[..self.n].iter().all(|p|p.offset.abs_diff(offset)>=4),"duplicate or excess RELA")?;
   self.patches[self.n]=Patch{offset,bits}; self.n+=1; Ok(())
 }
 fn layout(&mut self,c:Contract<'_>,s:&[u8],machine:u16,manager:bool)->Result<Layout>{
   let elf=ElfBytes::<LittleEndian>::minimal_parse(s).map_err(|_|"ELF")?;
   let h=elf.ehdr;
   let flags=match machine{62|183=>0,243=>1,258=>0x41,_=>return Err("machine")};
   check(s.starts_with(b"\x7fELF\x02\x01\x01\0\0") && h.e_machine==machine && h.e_flags==flags && h.e_shnum<=64 && h.e_shentsize==64 && h.e_ehsize==64 && h.version==1 && s.len()<=LIMIT && c.kind==2 && c.mode==2 && c.machines().any(|m|m==machine),"rescue ELF ABI")?;
   let d=c.details(TargetAbi{machine,osabi:0,version:0,flags},s)?;
   let desc=d.description;
   if manager {
       check(((c.name=="chimera" && desc.cap_limit==5) || (c.name=="partition" && desc.cap_limit==1)) && desc.required==1024 &&
           d.slot==256 && d.align==64 && d.init==0 && desc.role==0,"manager geometry")?;
   } else {
   check(desc.required==1024 && (desc.cap_limit==0 || c.name=="execution" && desc.cap_limit==1) && d.slot==256 && d.align==64 && d.init==0 && desc.role>0 && NAMES.get(desc.role as usize-1)==Some(&c.name),"rescue runtime geometry")?;
   }
   let mut r=Reader(d.language);
   check(r.take(4)?==if manager{b"GLC1"}else{b"GLR1"},"rescue language")?;
   let len=r.u32()? as usize;
   let work=r.loc()?;
   check(r.array::<32>()?!=[0;32] && r.take(24)?==[0;24] && r.0.len()==len && r.0.starts_with(if manager && c.name=="partition"{b"LLGo/partition/1\0kernel\0"}else if manager{b"LLGo/chimera/1\0kernel\0"}else{b"LLGo/rescue/1\0"}) && hash(r.0)==desc.runtime,"rescue language descriptor")?;
   let sections=elf.section_headers().ok_or("section table")?;
   let section=|n:u32|sections.get(n as usize).map_err(|_|"section");
   let mut sizes=[0;3];
   let mut cursor=0usize;
   let mut table=0;
   let mut tls=0;
   let mut symtab=0;
   for (g,flags) in [6,2,3].into_iter().enumerate(){
     let start=cursor;
     for (i,sh) in sections.iter().enumerate(){
       if sh.sh_type==SHT_SYMTAB {symtab=i as u32;check(sh.sh_entsize==24 && sh.sh_size%24==0 && sh.sh_size<=24*512,"symbol table size")?;}
       check(!matches!(sh.sh_type,SHT_REL|19|SHT_DYNAMIC|SHT_DYNSYM) && (sh.sh_flags&2==0 || matches!(sh.sh_flags,2|3|6)),"unsupported ELF section")?;
       if sh.sh_flags!=flags{continue;}
       let a=sh.sh_addralign.max(1);
       check(a.is_power_of_two() && a<=4096 && sh.sh_size<=LIMIT as u64 && sh.sh_addr==0,"resident section extent")?;
       if sh.sh_type==SHT_PROGBITS {elf.section_data(&sh).map_err(|_|"section data")?;}
       cursor=cursor.next_multiple_of(a as usize);
       self.sections[i]=cursor;
       cursor+=sh.sh_size as usize;
     }
     if g==1{table=cursor.next_multiple_of(8);cursor=table+64;}
     if g==2{tls=cursor.next_multiple_of(64);cursor=tls+512;}
     cursor=cursor.next_multiple_of(if manager && machine==258 {16384} else {PAGE});
     check(cursor>start && cursor<=LIMIT,"rescue image size")?;
     sizes[g]=cursor-start;
   }
   let resolve=|loc:image::Loc,f:u64|->Result<usize>{
       let sh=section(loc.section)?;
       let alignment=match machine{62=>1,243=>2,_=>4};
       check(sh.sh_flags==f && loc.offset<sh.sh_size && sh.sh_type==SHT_PROGBITS && (f!=6 || loc.offset+alignment<=sh.sh_size && loc.offset%alignment==0 && sh.sh_addralign>=alignment),"invalid rescue coordinate")?;
       Ok(self.sections[loc.section as usize]+loc.offset as usize)
   };
   let mut entries=[0;7];
   for (k,l) in d.entries.into_iter().chain([work]).enumerate(){
       let p=resolve(l,6)?;
       check(!entries[..k].contains(&p),"aliased rescue entry")?;
       entries[k]=p;
   }
   let start=resolve(d.start,2)?;
   let metadata=resolve(d.meta,2)?;
   let (syms,names)=elf.symbol_table().map_err(|_|"symbol table")?.ok_or("symbols")?;
   for (i,sym) in syms.iter().enumerate(){
      let typ=sym.st_info&15;
      let name=names.get(sym.st_name as usize).map_err(|_|"symbol name")?;
      check(i==0 || ((typ==4 || machine==243 && sym.st_info==0 && name=="$d" && sym.st_size==0 && sym.st_value==0) && sym.st_shndx==SHN_ABS) ||
        (sym.st_shndx>0 && (sym.st_shndx as usize)<sections.len() && typ<=3 && sym.st_info>>4<=2 &&
         sym.st_value.checked_add(sym.st_size).is_some_and(|v|section(sym.st_shndx as u32).is_ok_and(|sh|v<=sh.sh_size))),"unsupported symbol")?;
   }
   for sh in sections.iter().filter(|sh|sh.sh_type==SHT_RELA){
     let dest=section(sh.sh_info)?;
     check(sh.sh_entsize==24 && sh.sh_size%24==0 && sh.sh_size<=96*24 && sh.sh_link==symtab && dest.sh_flags==6,"non-code or malformed RELA")?;
     let origin=self.sections[sh.sh_info as usize];
     let code=elf.section_data(&dest).map_err(|_|"text")?.0;
     let read=|o:usize|->Result<u32>{Ok(u32::from_le_bytes(code.get(o..o+4).ok_or("RELA out of text")?.try_into().unwrap()))};
     let mut pair=None;
     for rel in elf.section_data_as_relas(&sh).map_err(|_|"RELA")?{
       let kind=rel.r_type;
       if kind==0 {continue;}
       let sym=syms.get(rel.r_sym as usize).map_err(|_|"symbol index")?;
       let sec=section(sym.st_shndx.into())?;
       let base=self.sections[sym.st_shndx as usize];
       let off=sym.st_value as i128+rel.r_addend as i128;
       let adj=if machine==62{off+4}else{off};
       check(sec.sh_flags&2!=0 && adj>=0 && adj<sec.sh_size as i128 && rel.r_offset<dest.sh_size,"unresolved RELA target")?;
       let t=base as i64+off as i64;
       let o=rel.r_offset as usize;
       let p=origin+o;
       let delta=(t-p as i64) as u32; // both locations within one 2 MiB image
       let ins=read(o)?;
       let to_code=sec.sh_flags==6;
       let bits=match (machine,kind){
         (62,2|4) if kind==2 || to_code && o>0 && matches!(code[o-1],0xe8|0xe9)=>delta,
         (183,282|283) if to_code && (delta|p as u32)&3==0 && ins==if kind==282{0x14000000}else{0x94000000}=>ins|(delta>>2&0x3ffffff),
         (183,275) if pair.is_none() && p%4==0 && ins&!31==0x90000000 && ins&31!=31=>{
           pair=Some((p,t,ins&31));
           let pages=((t>>12)-(p as i64>>12)) as u32;
           ins|(pages&3)<<29|((pages>>2)&0x7ffff)<<5
         },
         (183,277|286)=>{
           let (hi,target,reg)=pair.take().ok_or("orphan ADRP low")?;
           check(t==target && (!manager || p==hi+4) && (hi+4..=hi+12).contains(&p) && p%4==0 && (ins>>5)&31==reg,"ADRP pair")?;
           for j in (hi+4..p).step_by(4){
             let w=read(j-origin)?;
             check((w&31)!=reg && (w==0x910003fd || w==0xaa1f03e1 || w&0xff800000==0xd2800000),"ADRP register interference")?;
           }
           let low=t as u32&4095;
           if kind==277 {check(ins&!1023==0x91000000,"ADD encoding")?;ins|low<<10}
           else {check(ins&!1023==0xf9400000 && low&7==0 && adj+8<=sec.sh_size as i128,"LDR encoding")?;ins|low<<7}
         },
         (258,66) if to_code && (delta|p as u32)&3==0 && matches!(ins,0x50000000|0x54000000)=>ins|((delta>>2)&65535)<<10|((delta>>18)&1023),
         (258,71) if pair.is_none() && p%4==0 && ins&!31==0x1a000000 && ins&31!=0=>{
           pair=Some((p,t,ins&31));ins|((((t+2048)>>12)-(p as i64>>12)) as u32&0xfffff)<<5
         },
         (258,72)=>{
           let (hi,target,reg)=pair.take().ok_or("orphan PCALA")?;
           check(t==target && p==hi+4 && ins&!1023==0x02c00000 && (ins>>5)&31==reg,"PCALA pair")?;
           ins|((t as u32)&4095)<<10
         },
         (243,18|19|23) if pair.is_none() && p%2==0 && ins&!0xf80==0x17 && ins&0xf80!=0=>{
           let reg=(ins>>7)&31;
           if kind==23{pair=Some((p,t,reg));}
           else{
             let jalr=read(o+4)?;
             check(to_code && delta&1==0 && jalr&!0xf80==0x67|reg<<15,"CALL pair")?;
             self.patch(p+4,jalr|delta<<20)?;
           }
           ins|(delta.wrapping_add(2048)&!4095)
         },
         (243,24)=>{
           let (hi,target,reg)=pair.take().ok_or("orphan PCREL")?;
           check(t==hi as i64 && rel.r_addend==0 && p==hi+4 && (ins>>15)&31==reg && matches!(ins&0xfff0707f,0x13|0x3003),"PCREL pair")?;
           ins|((target-hi as i64) as u32)<<20
         },
         _=>return Err("unsupported rescue relocation or instruction"),
       };
       self.patch(p,bits)?;
     }
     check(pair.is_none(),"missing low relocation")?;
   }
   Ok(Layout{rx:sizes[0],ro:sizes[1],rw:sizes[2],entries,start,metadata,table,tls,description:desc})
 }
}
pub fn validate(c:Contract<'_>,s:&[u8],machine:u16)->Result<Layout>{Plan::<RESIDENT_PATCHES>::new().layout(c,s,machine,false)}
pub fn load(c:Contract<'_>,s:&[u8],machine:u16,out:&mut[u8])->Result<Layout>{
 relocate::<RESIDENT_PATCHES>(c,s,machine,out,false)
}
pub(crate) fn manager(c:Contract<'_>,s:&[u8],machine:u16,out:Option<&mut[u8]>)->Result<Layout>{
 if let Some(out)=out { relocate::<SERVICE_PATCHES>(c,s,machine,out,true) }else{Plan::<SERVICE_PATCHES>::new().layout(c,s,machine,true)}
}
fn relocate<const N:usize>(c:Contract<'_>,s:&[u8],machine:u16,out:&mut[u8],manager:bool)->Result<Layout>{
 let mut plan=Plan::<N>::new();
 let l=plan.layout(c,s,machine,manager)?;
 let out=out.get_mut(..l.rx+l.ro+l.rw).ok_or("short staging area")?;
 let elf=ElfBytes::<LittleEndian>::minimal_parse(s).map_err(|_|"ELF")?;
 out.fill(0);
 for (i,sh) in elf.section_headers().ok_or("sections")?.iter().enumerate(){
   if sh.sh_flags&2!=0 && sh.sh_type==SHT_PROGBITS{
      let off=plan.sections[i];
      out[off..off+sh.sh_size as usize].copy_from_slice(elf.section_data(&sh).map_err(|_|"section")?.0);
   }
 }
 for p in &plan.patches[..plan.n]{out[p.offset..p.offset+4].copy_from_slice(&p.bits.to_le_bytes());}
 Ok(l)
}
