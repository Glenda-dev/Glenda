//! Allocation-free loader logic shared by the UEFI targets.
//!
//! These types describe the producer side of GBI1. The kernel decodes its
//! own snapshot without linking this library.
#![no_std]

pub mod acpi;
pub mod amd64;
pub mod image;
pub mod index;
#[cfg(any(test, target_arch = "loongarch64"))]
#[cfg_attr(test, allow(dead_code))]
pub mod la_efi;
pub mod memory;
pub mod paging;
pub mod platform;
mod resources;

pub type Result<T> = core::result::Result<T, &'static str>;
pub const PAGE: u64 = 4096;
pub const IMAGE: u64 = 0xffff_ffff_8000_0000;
pub const FIRST_PC: u64 = IMAGE + 0x100;
pub const WORKSPACE: u64 = IMAGE + 0x1000_0000;
pub const UART: u64 = IMAGE + 0x7000_0000;

pub fn pages(bytes: u64) -> Result<u64> {
    bytes
        .checked_next_multiple_of(PAGE)
        .ok_or("page length overflow")
}
