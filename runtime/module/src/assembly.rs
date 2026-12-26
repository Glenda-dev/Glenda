//! MODULE_ABI_V1 binary records. Parsing is allocation free and never grants
//! execution. Index approval, target qualification and installed capability
//! checks are separate operations, with inputs supplied by the host.
use super::Result;
use sha2::{Digest, Sha256};

mod contract;
pub mod fabric;
pub mod chimera;
mod image;
pub use image::*;
mod index;
pub mod minimal;
pub mod rescue;
mod start;
pub use contract::*;
pub use index::*;
pub use start::*;

pub type Hash = [u8; 32];

fn hash(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

fn check(ok: bool, error: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(error) }
}

#[derive(Debug, Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (value, tail) = self
            .0
            .split_at_checked(len)
            .ok_or("truncated module record")?;
        self.0 = tail;
        Ok(value)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| "truncated field")
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn header(&mut self, magic: &[u8; 4]) -> Result<()> {
        let len = self.0.len();
        check(
            self.take(4)? == magic && self.u32()? == 1 && self.u32()? as usize == len,
            "invalid record header",
        )
    }
    fn fixed(&mut self, count: u32, width: usize) -> Result<&'a [u8]> {
        self.take(
            (count as usize)
                .checked_mul(width)
                .ok_or("table overflow")?,
        )
    }
    fn str(&mut self) -> Result<&'a str> {
        let len = self.u16()?;
        let value = core::str::from_utf8(self.take(len.into())?).map_err(|_| "invalid UTF-8")?;
        check(!value.contains('\0'), "NUL string")?;
        Ok(value)
    }
    fn local(&mut self) -> Result<&'a str> {
        let value = self.str()?;
        check(local(value), "invalid local name")?;
        Ok(value)
    }
}

fn local(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn machine(m: u16) -> bool {
    matches!(m, 62 | 183 | 243 | 258)
}
