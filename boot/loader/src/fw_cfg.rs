//! Read the optional command line supplied by a QEMU virt or Q35 launcher.
//! Only the firmware CPU accesses the selector before ExitBootServices.
//! No fw_cfg device or firmware pointer is passed on to the kernel.
use glenda_boot_options::{KEY, MAX};
use glenda_loader::Result;

#[cfg(target_arch = "aarch64")]
const BASE: usize = 0x0902_0000;
#[cfg(target_arch = "riscv64")]
const BASE: usize = 0x1010_0000;
#[cfg(target_arch = "loongarch64")]
const BASE: usize = 0x1e02_0000;

fn select(key: u16) {
    // SAFETY: These are the fw_cfg registers of the supported QEMU
    // machines. UEFI still supplies the identity device mappings.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("out dx, ax", in("dx") 0x510u16, in("ax") key,
                         options(nomem,nostack,preserves_flags));
        #[cfg(not(target_arch = "x86_64"))]
        core::ptr::write_volatile((BASE + 8) as *mut u16, key.to_be());
    }
}

fn read<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    for byte in &mut bytes {
        // SAFETY: The byte-wide data register auto-increments on each
        // read from the selector just set by this CPU.
        unsafe {
            #[cfg(target_arch = "x86_64")]
            core::arch::asm!("in al, dx", in("dx") 0x511u16, out("al") *byte,
                             options(nomem,nostack,preserves_flags));
            #[cfg(not(target_arch = "x86_64"))]
            {
                *byte = core::ptr::read_volatile(BASE as *const u8);
            }
        }
    }
    bytes
}

pub fn command_line(out: &mut [u8; MAX + 1]) -> Result<usize> {
    select(0);
    if read::<4>() != *b"QEMU" {
        return Ok(0);
    }
    select(0x19);
    let count = u32::from_be_bytes(read());
    if count > 4096 {
        return Err("fw_cfg directory limit");
    }
    for _ in 0..count {
        let n = u32::from_be_bytes(read()) as usize;
        let key = u16::from_be_bytes(read());
        let _ = read::<2>();
        let name = read::<56>();
        if name.split(|&c| c == 0).next() != Some(KEY.as_bytes()) {
            continue;
        }
        if n > out.len() {
            return Err("kernel command line too long");
        }
        select(key);
        for byte in &mut out[..n] {
            *byte = read::<1>()[0];
        }
        return Ok(n - usize::from(n != 0 && out[n - 1] == 0));
    }
    Ok(0)
}
