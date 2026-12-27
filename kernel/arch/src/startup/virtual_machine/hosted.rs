//! The registered carrier alone owns the CPU while an entry is running.
//! Its IRQ saves a complete continuation. The scheduler, not the driver,
//! closes the old permit and rechecks the registration before each resume.
use super::*;
use crate::tasks::Frame;
use core::mem::offset_of;
core::arch::global_asm!(
    include_str!("hosted.S"),
    pc=const offset_of!(Frame,pc), tls=const offset_of!(Frame,tls),
    flags=const offset_of!(Frame,flags),fp=const offset_of!(Frame,fp),
    fpcr=const offset_of!(Frame,fpcr),fpsr=const offset_of!(Frame,fpsr),
);

#[repr(C)]
struct Exit {
    status: u64,
    irq: u64,
}

unsafe extern "C" {
    fn glenda_khi_run(context: *mut Frame) -> Exit;
    fn glenda_khi_return();
    fn glenda_hosted_invoke();
}

#[derive(Default)]
pub(super) struct Account {
    pub interrupts: u64,
    pub inside: u64,
    pub ticks: u64,
    pub permits: u64,
    pub checked: u64,
    pub guard_irqs: u64,
    pub guard_armed: bool,
    pub guard_warmup: u64,
    pub samples: u64,
    pub neon: u64,
    pub relative_pc: u64,
    pub stack_depth: u64,
    pub invalid_samples: u64,
}

// The Mach adapter installs this pattern on its own first activation.
// CPU0 has returned to the supervisor, the registered stack remains
// mapped and pinned, and no other CPU can hold the execution permit.
fn resident_guard(stack: u64) -> bool {
    (0..256usize).step_by(8).all(|offset| {
        let expected = u64::from_le_bytes(core::array::from_fn(|i| (offset + i) as u8 ^ 0xa5));
        // SAFETY: registration requires an aligned 64 KiB private stack.
        let actual = unsafe { ((stack as *const u8).add(offset) as *const u64).read_volatile() };
        actual == expected
    })
}

impl Account {
    pub(super) fn call(
        &mut self,
        boot: &BootInfo<'_>,
        b: &mut Binding,
        frame: &mut [u64; 16],
        ram: u64,
        size: u64,
    ) -> Result<u64> {
        let mut ctx = Frame::new(b.cfg.entry, b.cfg.stack[0] + b.cfg.stack[1]);
        ctx.regs[..3].copy_from_slice(&[frame.as_mut_ptr() as u64, ram, size]);
        ctx.regs[30] = glenda_khi_return as *const () as u64;
        ctx.tls = b.cfg.tls;
        let slice = boot.clock_hz().div_ceil(1000);
        if machine::at_el2() {
            return Err("hosted EL1 required");
        }
        for _ in 0..1000 {
            let entry = b
                .carrier
                .enter(&INITIAL.lock())
                .map_err(|_| "hosted enter")?;
            if entry.pc != b.cfg.entry
                || entry.sp != b.cfg.stack[0] + b.cfg.stack[1]
                || entry.tls != ctx.tls
                || !(b.cfg.stack[0] + 16..=entry.sp).contains(&ctx.sp())
                || ctx.sp() % 16 != 0
                || ctx.pc % 4 != 0
            {
                return Err("hosted continuation");
            }
            let start = machine::ticks();
            self.permits += 1;
            machine::arm_timer(start.checked_add(slice).ok_or("hosted deadline")?)?;
            let exit = crate::platform::with_hosted(&b.carrier, || {
                // SAFETY: The signed code uses its pinned stack and private
                // TLS. CPU0 has no concurrent users of SP_EL0, VBAR or SIMD.
                // The vector restores all host state before returning.
                unsafe { glenda_khi_run(&mut ctx) }
            })?;
            if exit.irq != 0 {
                machine::acknowledge_timer()?;
            } else {
                machine::stop_timer()?;
            }
            self.ticks = self
                .ticks
                .checked_add(machine::ticks().saturating_sub(start))
                .ok_or("hosted charge")?;
            b.carrier
                .leave(&INITIAL.lock())
                .map_err(|_| "hosted leave")?;
            if ctx.tls != entry.tls || ctx.sp() & 15 != 0
                || !(b.cfg.stack[0] + 16..=entry.sp).contains(&ctx.sp())
                || (exit.irq == 0 && ctx.sp() != entry.sp)
            {
                return Err("hosted return SP or TLS");
            }
            if self.guard_armed {
                if !resident_guard(b.cfg.stack[0]) {
                    return Err("hosted stack guard changed");
                }
                self.guard_irqs += u64::from(exit.irq != 0);
            } else if self.checked == self.interrupts && exit.irq == 0 {
                // Other approved KHP1 programs need not use this pattern.
                self.guard_armed = resident_guard(b.cfg.stack[0]);
                self.guard_warmup = self.interrupts;
            }
            self.checked += 1;
            if exit.irq == 0 {
                return Ok(exit.status);
            }
            self.interrupts += 1;
            if (b.cfg.code[0]..b.cfg.code[0] + b.cfg.code[1]).contains(&ctx.pc) {
                self.inside += 1;
                // Observation only. The optional signed arithmetic loop has
                // no effect on permit, charging or resume decisions.
                if ctx.regs[15] == 0x4b48_4250 {
                    let sum = ctx.regs[19].wrapping_mul(3).wrapping_add(ctx.regs[20]);
                    let depth = (b.cfg.stack[0] + b.cfg.stack[1]).saturating_sub(ctx.sp());
                    if self.samples == 0 {
                        self.relative_pc = ctx.pc - b.cfg.code[0];
                        self.stack_depth = depth;
                    }
                    if !matches!(sum, 0xc03141 | 0xc03144)
                        || depth != self.stack_depth
                        || ctx.tls != b.cfg.tls
                    {
                        self.invalid_samples += 1;
                    }
                    if ctx.fpsr == 2 && ctx.fpcr == 2 << 22
                        && ctx.fp.iter().flatten().flat_map(|v| v.to_le_bytes()).enumerate()
                            .all(|(i, b)| b == (i as u8 ^ 0x6a))
                    {
                        self.neon += 1;
                    }
                    self.samples += 1;
                }
            } else if ctx.pc != glenda_khi_return as *const () as u64
                && ctx.pc != glenda_hosted_invoke as *const () as u64
                && ctx.pc != gateway_return()
            {
                return Err("hosted IRQ outside registered carrier");
            }
        }
        Err("hosted budget exhausted")
    }
}
fn gateway_return() -> u64 {
    unsafe extern "C" {
        fn glenda_hosted_ret();
    }
    glenda_hosted_ret as *const () as u64
}
