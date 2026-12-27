//! Interrupt controller protocols for kernel-owned boot resources.
#![no_std]
pub mod extioi;
pub mod msix;
pub mod plic;
#[cfg(target_arch = "aarch64")]
pub mod spi;
