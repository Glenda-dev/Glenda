use super::{Result, Source, machine};
use core::arch::{asm, global_asm};
use glenda_interrupt::extioi::Registers;
pub(super) struct Io;
impl Registers for Io {
    fn read(&self, reg: u32) -> u32 {
        let v: u64;
        // SAFETY: PLV0 IOCSR, controller driver provides aligned register indices.
        unsafe {
            asm!("dbar 0","iocsrrd.w {},{}","dbar 0",out(reg)v,in(reg)u64::from(reg),options(nostack));
        }
        v as u32
    }
    fn write(&self, reg: u32, value: u32) {
        // SAFETY: Only the serialized storage owner programs this disabled bank.
        unsafe {
            asm!("dbar 0","iocsrwr.w {},{}","dbar 0",in(reg)u64::from(value),in(reg)u64::from(reg),options(nostack));
        }
    }
}
fn wide(reg: u64) -> u64 {
    let v: u64;
    // SAFETY: architectural IOCSR feature or miscellaneous function register.
    unsafe {
        asm!("iocsrrd.d {},{}",out(reg)v,in(reg)reg,options(nostack));
    }
    v
}
fn features() -> u64 {
    wide(8)
}
fn mode() -> u64 {
    wide(0x420)
}
fn masks() -> u32 {
    (0..8).fold(0, |v, i| v | Io.read(0x1600 + i * 4))
}
pub(super) fn supported() -> bool {
    const MSI_AND_EXTIOI: u64 = (1 << 2) | (1 << 3);
    const ENCODE_OR_DMSI: u64 = (1 << 49) | (1 << 51);
    // Only take over an idle controller. On QEMU virt, the extended
    // interface is present when MISC_FUNC advertises disabled EXTIOI.
    features() & MSI_AND_EXTIOI == MSI_AND_EXTIOI
        && mode() & ENCODE_OR_DMSI == 0
        && masks() == 0
        && (mode() & (1 << 48) != 0 || (virt() & 3 == 3 && Io.read(VCTRL) == 0))
}
const VCTRL: u32 = 0x40000004;
fn virt() -> u32 {
    Io.read(0x40000000)
}
pub(super) fn enable() -> Result<bool> {
    if !supported() {
        return Err("EXTIOI mode changed");
    }
    if mode() & (1 << 48) != 0 {
        return Ok(false);
    }
    Io.write(VCTRL, 2);
    if Io.read(VCTRL) != 2 || mode() & (1 << 48) == 0 {
        return Err("EXTIOI enable failed");
    }
    Ok(true)
}
pub(super) fn restore(owned: bool) -> Result<()> {
    if owned {
        Io.write(VCTRL, 0);
        if Io.read(VCTRL) != 0 || mode() & (1 << 48) != 0 {
            return Err("EXTIOI release failed");
        }
    }
    Ok(())
}
pub(super) fn quiet(s: Source) -> Result<()> {
    if machine::csr::<5>() & (1 << s.cascade) != 0 {
        return Err("EXTIOI cascade busy");
    }
    Ok(())
}
// This private vector only observes ESTAT. The caller checks that the
// interrupted CPU also owns the COREISR bit before acknowledging it.
global_asm!(
    r#"
.pushsection .text
.balign 4096
.globl glenda_ext_vector
.hidden glenda_ext_vector
glenda_ext_vector:
 csrwr $t0,0x32
 csrrd $t0,5
 csrwr $t0,0x34
 csrrd $t0,0x34
 srli.d $t0,$t0,16
 bnez $t0,glenda_fault_vector
 li.w $t0,4
 csrxchg $zero,$t0,1
 csrrd $t0,0x32
 ertn
.popsection
"#
);
unsafe extern "C" {
    fn glenda_ext_vector();
}
fn put<const CSR: u32>(v: u64) {
    // SAFETY: PLV0, touched only in the private wait with CRMD.IE clear.
    unsafe {
        asm!("csrwr {},{id}",inout(reg)v=>_,id=const CSR,options(nostack));
    }
}
pub(super) fn wait(source: Source, deadline: u64) -> Result<u64> {
    let pin = 1u64 << source.cascade;
    let ecfg = machine::csr::<4>();
    let entry = machine::csr::<12>();
    let saved = machine::csr::<0x34>();
    let temp = machine::csr::<0x32>();
    put::<4>(pin | (1 << 11));
    machine::arm_timer(deadline)?;
    let mut sleeps = 0;
    loop {
        if machine::ticks() >= deadline {
            return Err("EXTIOI deadline");
        }
        // SAFETY: IDLE observes pending enabled inputs even with IE masked.
        unsafe {
            asm!("idle 0", options(nostack));
        }
        sleeps += 1;
        if machine::csr::<5>() & pin != 0 {
            break;
        }
        if machine::csr::<5>() & (1 << 11) != 0 {
            return Err("EXTIOI timeout");
        }
    }
    machine::stop_timer()?;
    put::<4>(pin);
    put::<0x34>(0);
    put::<12>(glenda_ext_vector as *const () as u64);
    // SAFETY: Only our pending cascade is enabled. The handler clears
    // PRMD.PIE and returns to this exact stack with interrupts masked.
    unsafe {
        asm!("ibar 0","li.w $t0,4","li.w $t1,4","csrxchg $t0,$t1,0",out("$r12")_,out("$r13")_,options(nostack));
    }
    while machine::csr::<0x34>() == 0 && machine::ticks() < deadline {
        core::hint::spin_loop();
    }
    machine::disable_preemption();
    let cause = machine::csr::<0x34>();
    put::<12>(entry);
    put::<4>(ecfg);
    put::<0x34>(saved);
    put::<0x32>(temp);
    if cause >> 16 != 0 || cause & pin == 0 {
        return Err("unexpected EXTIOI cause");
    }
    source.ack(&Io)?;
    quiet(source)?;
    Ok(sleeps)
}
