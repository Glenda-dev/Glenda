//! Allocation-free client for the first native user thread on 64-bit LE targets.
#![no_std]
mod boot;
mod ipc;
pub use boot::Boot;
pub use ipc::{Client, Reply};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Boot,
    Window,
    Missing,
    Range,
    Malformed,
    Exhausted,
    NotSubmitted(i64),
    Kernel(i64),
    Business(i64),
    InFlight(i64),
}

fn word<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    let mut v = [0; N];
    v.copy_from_slice(&bytes[at..at + N]);
    v
}
fn u32_at(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(word(bytes, at)) as usize
}
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(word(bytes, at))
}

#[cfg(test)]
mod tests;
