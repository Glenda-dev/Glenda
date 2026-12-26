//! Tree-local approval profile for the explicit core-only test product.
//! BootModule 1 is exactly GMI1. BootModule 2 is the detached signature.
//! The key is provisioned in both binaries, never selected by either item.
use super::*;
use ed25519_dalek::{Signature, VerifyingKey};

pub const APPROVAL_FILE:&str="boot.apv";

pub fn encode(kernel:&[u8],development:bool)->[u8;64]{
    let mut bytes=[0;64];
    bytes[..12].copy_from_slice(b"GMI1\x01\0\0\0\x40\0\0\0");
    bytes[12]=u8::from(development);
    bytes[32..].copy_from_slice(&hash(kernel));
    bytes
}

pub fn parse(bytes:&[u8])->Result<Index<'_>>{
    check(bytes.len()==64,"nonempty or truncated binary product")?;
    Index::parse(bytes)
}

/// The compact approval is domain-separated from JSON revisions 7 and 10.
/// Formal four-slice products have one approval for all four machines.
pub fn message(index:&[u8],running:u16)->Result<[u8;96]>{
    let parsed=parse(index)?;
    check(machine(running),"unsupported minimal machine")?;
    let mut data=[0;96];
    data[..22].copy_from_slice(b"Glenda/GMI1/minimal/v1");
    data[24..28].copy_from_slice(&1u32.to_le_bytes());
    if parsed.development(){data[28..30].copy_from_slice(&running.to_le_bytes());}
    data[32..].copy_from_slice(index);
    Ok(data)
}
pub fn verify(index:&[u8],signature:&[u8],running:u16,public:&str)->Result<()>{
    let mut key=[0;32];
    hex::decode_to_slice(public,&mut key).map_err(|_|"missing GMI1 authority")?;
    let key=VerifyingKey::from_bytes(&key).map_err(|_|"invalid GMI1 authority")?;
    let signature=Signature::from_slice(signature).map_err(|_|"GMI1 approval length")?;
    key.verify_strict(&message(index,running)?,&signature).map_err(|_|"unapproved GMI1 product")
}
