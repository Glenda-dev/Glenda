#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

//! Platform entry, address translation and privilege transitions.

#[cfg(target_os = "none")]
mod carrier;
#[cfg(target_os = "none")]
mod leaf;
#[cfg(target_os = "none")]
mod log_buffer;
#[cfg(all(target_os = "none", target_arch = "loongarch64"))]
#[path = "loongarch64.rs"]
mod machine;
#[cfg(all(target_os = "none", target_arch = "riscv64"))]
#[path = "riscv64.rs"]
mod machine;
#[cfg(all(target_os = "none", target_arch = "aarch64"))]
#[path = "aarch64.rs"]
mod machine;
#[cfg(all(target_os = "none", target_arch = "x86_64"))]
#[path = "x86_64.rs"]
mod machine;
#[cfg(target_os = "none")]
mod pages;
#[cfg(target_os = "none")]
mod paging;
#[cfg(target_os = "none")]
mod platform;
#[cfg(target_os = "none")]
mod serial;
#[cfg(target_os = "none")]
mod hardware;
#[cfg(target_os = "none")]
mod preempt;
#[cfg(target_os = "none")]
mod resident;
#[cfg(target_os = "none")]
#[cfg_attr(target_arch = "x86_64", path = "x86_64/sources.rs")]
mod sources;
#[cfg(target_os = "none")]
mod tasks;
#[cfg(target_os = "none")]
mod vm;

#[cfg(target_os = "none")]
pub use platform::report_panic;
#[cfg(target_os = "none")]
mod smp;
#[cfg(target_os = "none")]
mod startup;
#[cfg(target_os = "none")]
mod user;
#[cfg(any(target_os = "none", test))]
mod usercopy;
