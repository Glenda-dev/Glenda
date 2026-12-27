//! Temporary EL1h vector. Enter it only after HPPIR names this SPI.
//! Leave the SGI (priority 0x60) and physical timer (0x80) pending.
use super::{Result, machine};
use arm_gic::{IntId, InterruptGroup, gicv3::GicCpuInterface as Cpu};
use core::arch::{asm, global_asm};

global_asm!(
    r#"
.pushsection .text,"ax"
.balign 2048
.global glenda_block_vector
glenda_block_vector:
.rept 5
    b .Lblock_fault
    .balign 128
.endr
    b .Lblock_irq
    .balign 128
.rept 10
    b .Lblock_fault
    .balign 128
.endr
.Lblock_fault:
    mrs x0,esr_el1
    mrs x1,elr_el1
    mrs x2,far_el1
    b glenda_fault
.Lblock_irq:
    mrs x0,spsr_el1
    orr x0,x0,#128
    msr spsr_el1,x0
    mov x0,#1
    eret
.popsection
"#
);

fn enter() -> bool {
    let flag: u64;
    // SAFETY: I is set on entry and exit. The vector touches only x0 and
    // masks another IRQ on return. No Rust code executes in the open window.
    unsafe {
        asm!(
   "mrs x9,vbar_el1","mrs x10,elr_el1","mrs x11,spsr_el1",
   "adrp x12,glenda_block_vector","add x12,x12,:lo12:glenda_block_vector",
   "mov x0,#0","msr vbar_el1,x12","isb",
   "msr daifclr,#2","isb","nop","msr daifset,#2","isb",
   "msr vbar_el1,x9","msr elr_el1,x10","msr spsr_el1,x11","isb",
   out("x0")flag,out("x9")_,out("x10")_,out("x11")_,out("x12")_,options(nostack))
    }
    flag == 1
}

pub(super) fn claim(id: IntId, deadline: u64) -> Result<u64> {
    let group = InterruptGroup::Group1;
    let mut waits = 0;
    machine::arm_timer(deadline)?;
    while Cpu::get_pending_interrupt(group) != Some(id) {
        if machine::ticks() >= deadline {
            machine::stop_timer()?;
            return Err("block SPI timeout");
        }
        // SAFETY: DAIF.I stays set. Both the SPI and timer may wake WFI.
        unsafe { asm!("dsb sy", "wfi", options(nostack)) }
        waits += 1;
    }
    machine::stop_timer()?;
    let old = Cpu::get_priority_mask();
    Cpu::set_priority_mask(0x60);
    // SAFETY: serialize priority before allowing exception entry.
    unsafe { asm!("isb", options(nostack)) }
    let admitted = (0x21..=0x60).contains(&Cpu::get_priority_mask())
        && Cpu::get_pending_interrupt(group) == Some(id)
        && (0..32).any(|_| enter())
        && Cpu::get_pending_interrupt(group) == Some(id)
        && Cpu::get_and_acknowledge_interrupt(group) == Some(id);
    Cpu::set_priority_mask(old);
    // SAFETY: synchronize the restored CPU interface before returning.
    unsafe { asm!("isb", options(nostack)) }
    if !admitted {
        return Err("block SPI vector");
    }
    Ok(waits)
}
