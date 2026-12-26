//! Restricted, two-resident fixed-stack LLGo profile. This approval domain
//! cannot authorize ordinary Go, user modules or arbitrary index entries.
use super::*;
use ed25519_dalek::{Signature,VerifyingKey};
pub(super) mod relocate;
pub use relocate::{Layout,load,validate};

pub const NAMES:[&str;2]=["execution","memory"];
pub const FILES:[&str;2]=["m0000002.fat","m0000003.fat"];

pub fn parse(bytes:&[u8])->Result<Index<'_>>{
    check(bytes.len()<=4096,"oversize rescue product")?;
    let index=Index::parse(bytes)?;
    check(index.modules().len()==2 && index.links().len()==0,"rescue shape")?;
    index.verify_order(&[1,2])?;
    for (i,m) in index.modules().enumerate(){
        let n=i as u32+1;
        let c=m.contract;
        check(m.id==n+1 && c.name==NAMES[i] && c.mode==2 && c.kind==2 &&
            c.machines().eq([62,183,243,258]) && c.imports().len()==0 &&
            index.instance(n)?==Instance{number:n,id:m.id,role:n as u16,flags:3,threads:1,plan:n.into()},
            "rescue role or package")?;
    }
    Ok(index)
}

pub fn message(bytes:&[u8],machine_id:u16)->Result<[u8;64]>{
    check(machine(machine_id),"unsupported rescue machine")?;
    let index=parse(bytes)?;
    let mut out=[0;64];
    out[..21].copy_from_slice(b"Glenda/GMI1/rescue/v1");
    out[24..28].copy_from_slice(&1u32.to_le_bytes());
    if index.development(){out[28..30].copy_from_slice(&machine_id.to_le_bytes());}
    out[32..].copy_from_slice(&index.digest());
    Ok(out)
}
pub fn verify(bytes:&[u8],signature:&[u8],running:u16,public:&str)->Result<()>{
    let mut key=[0;32];
    hex::decode_to_slice(public,&mut key).map_err(|_|"missing rescue authority")?;
    let key=VerifyingKey::from_bytes(&key).map_err(|_|"invalid rescue authority")?;
    let signature=Signature::from_slice(signature).map_err(|_|"rescue approval length")?;
    key.verify_strict(&message(bytes,running)?,&signature).map_err(|_|"unapproved rescue product")
}
pub fn select<'a>(index:&Index<'_>,id:u32,bytes:&'a[u8],machine:u16)->Result<&'a [u8]>{
    let m=index.module(id)?;
    check(m.size==bytes.len() as u64 && m.file==hash(bytes),"rescue delivery digest")?;
    let mut selected=None;
    let all=[62,183,243,258];
    let targets=if index.development(){core::slice::from_ref(&machine)}else{&all[..]};
    image::fat(bytes,targets.iter().copied(),|abi,s|{
        let layout=validate(m.contract,s,abi.machine)?;
        let worker=index.modules().len()==4 && id==2;
        check(layout.description.cap_limit==u32::from(worker),"unexpected rescue endpoint capacity")?;
        if abi.machine==machine{selected=Some(s);}
        Ok(())
    })?;
    selected.ok_or("missing rescue slice")
}
