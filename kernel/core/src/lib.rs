#![no_std]
#![forbid(unsafe_code)]

//! Machine-independent mechanism and validation for Glenda ABI 1.

pub mod boot;
pub mod budget;
pub mod carrier;
pub mod clock;
pub mod cspace;
pub mod dma;
pub mod hypervisor;
pub mod invoke;
pub mod ipc;
pub mod irq;
pub mod scheduling;
pub mod untyped;

#[cfg(test)]
mod tests;
