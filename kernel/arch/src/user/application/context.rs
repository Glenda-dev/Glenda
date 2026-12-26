//! CPU portion of a GMG1 Thread. Only for the matched Native Invoke
//! continuation, never a timer frame. The caller authenticates the stop,
//! image, profile, point and logical thread before granting execution.
//! All supported targets are little endian. No Frame padding is serialized.
use super::{Frame, Result, machine};

#[cfg(target_arch = "x86_64")]
const FORMAT: (u64, u64, usize, u64, u64) = (62, 1, 832, 1, 0xcd5);
#[cfg(target_arch = "aarch64")]
const FORMAT: (u64, u64, usize, u64, u64) = (183, 2, 520, 4, 0xf000_0000);
#[cfg(target_arch = "riscv64")]
const FORMAT: (u64, u64, usize, u64, u64) = (243, 3, 264, 2, 0);
#[cfg(target_arch = "loongarch64")]
const FORMAT: (u64, u64, usize, u64, u64) = (258, 4, 272, 4, 0);

pub(super) const BYTES: usize = 352 + FORMAT.2;
type Words = [u64; BYTES / 8];
const BAD: &str = "migration context";
#[cfg(target_arch = "x86_64")]
const ORDER: [usize; 15] = [0, 3, 1, 2, 6, 7, 5, 8, 9, 10, 11, 12, 13, 14, 15];

/// A local release profile, including the component offsets actually used
/// by tasks/x86_64.S, must match even when CPUID reports equal total sizes.
pub(super) fn profile() -> Result<[u64; 8]> {
    let (isa, kind, len, align, flags) = FORMAT;
    let mut p = [isa, kind, len as u64, align, flags, 0, 0, 0];
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::{__cpuid_count, _xgetbv};
        if __cpuid_count(1, 0).ecx & (1 << 27) == 0 {
            return Err(BAD);
        }
        // SAFETY: OSXSAVE was observed and XCR0 is always defined.
        let xcr = unsafe { _xgetbv(0) };
        let info = __cpuid_count(13, 0);
        let avx = __cpuid_count(13, 2);
        if xcr != 7 || info.ebx != 832 || avx.ebx != 576 || avx.eax != 256 || avx.ecx & 1 != 0 {
            return Err(BAD);
        }
        p[5..].copy_from_slice(&[xcr, avx.ebx.into(), avx.eax.into()]);
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        // The task switch sets FPEN alone, VS=Off, or scalar EUEN respectively.
        p[5] = 1;
    }
    Ok(p)
}

fn clear_args(regs: &mut [u64; 32]) {
    for i in machine::INPUTS {
        regs[i] = 0
    }
    regs[machine::NUMBER] = 0;
    #[cfg(target_arch = "x86_64")]
    {
        regs[1] = 0;
        regs[11] = 0;
    }
}

fn validate(w: &Words, pc: u64) -> Result<()> {
    let (isa, kind, len, align, mask) = FORMAT;
    if w[0] != isa
        || w[1] != pc
        || pc == 0
        || !pc.is_multiple_of(align)
        || w[2] < 16
        || !w[2].is_multiple_of(if isa == 62 { 8 } else { 16 })
        || w[5] & !mask != 0
        || w[6] != kind
        || w[7] != len as u64
        || w[40..44] != [0; 4]
        || isa != 62 && w[4] != 0
        || w[1..5].iter().any(|a| *a >= 1 << 38)
    {
        return Err(BAD);
    }
    let e = &w[44..];
    let ok = match isa {
        62 => {
            w[23..40] == [0; 17]
                && e[64] & !7 == 0
                && e[65..72] == [0; 7]
                && e[52..64] == [0; 12]
                && e[3] as u32 & !0xffbf == 0
                && e[3] >> 32 <= 0xffff
                && e[0] & 0xf800_ff00_0000_0000 == 0
                && e[4..20].chunks_exact(2).all(|v| v[1] >> 16 == 0)
        }
        183 => w[39] == 0 && e[64] & !0x07c0_0000_f800_009f == 0,
        243 => w[8] == 0 && w[10] == w[2] && w[12] == w[3] && e[32] <= 255 && ((e[32] >> 5) <= 4),
        258 => {
            w[8] == 0 && w[11] == w[2] && w[10] == w[3] && e[32] <= 255 && e[33] & !0x1f1f_031f == 0
        }
        _ => false,
    };
    if !ok {
        return Err(BAD);
    }
    Ok(())
}

pub(super) fn export(frame: &Frame, pc: u64, out: &mut [u8]) -> Result<()> {
    profile()?;
    if out.len() != BYTES {
        return Err(BAD);
    }
    let mut w = [0; BYTES / 8];
    let (isa, kind, len, _, mask) = FORMAT;
    w[..8].copy_from_slice(&[
        isa,
        frame.pc,
        frame.sp(),
        frame.tls,
        0,
        frame.flags & mask,
        kind,
        len as u64,
    ]);
    let mut regs = frame.regs;
    clear_args(&mut regs);
    let (c, e) = w.split_at_mut(44);
    #[cfg(target_arch = "x86_64")]
    {
        if frame.flags & !(mask | 0x202) != 0 {
            return Err(BAD);
        }
        c[4] = frame.gs;
        for (i, j) in ORDER.into_iter().enumerate() {
            c[8 + i] = regs[j]
        }
        e.copy_from_slice(&frame.xstate.0);
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        if frame.flags & !mask != 0 {
            return Err(BAD);
        }
        c[8..40].copy_from_slice(&regs);
    }
    #[cfg(target_arch = "aarch64")]
    {
        c[39] = 0;
        e[..64].copy_from_slice(frame.fp.as_flattened());
        e[64] = u64::from(frame.fpsr) | (u64::from(frame.fpcr) << 32);
    }
    #[cfg(target_arch = "riscv64")]
    {
        e[..32].copy_from_slice(&frame.fp);
        e[32] = frame.fcsr.into();
    }
    #[cfg(target_arch = "loongarch64")]
    {
        if frame.lasx != 2
            || frame.fcc.iter().any(|b| *b > 1)
            || frame.fp.iter().any(|r| r[1..] != [0; 3])
        {
            return Err(BAD);
        }
        for (i, r) in frame.fp.iter().enumerate() {
            e[i] = r[0]
        }
        for (i, b) in frame.fcc.iter().enumerate() {
            e[32] |= u64::from(*b) << i
        }
        e[33] = frame.fcsr.into();
    }
    validate(&w, pc)?;
    for (dst, v) in out.as_chunks_mut::<8>().0.iter_mut().zip(w) {
        *dst = v.to_le_bytes()
    }
    Ok(())
}

pub(super) fn restore(
    input: &[u8],
    pc: u64,
    tls: [u64; 2],
    permits: impl Fn(u64, u64, u8) -> bool,
    result: [u64; 3],
) -> Result<Frame> {
    profile()?;
    if input.len() != BYTES {
        return Err(BAD);
    }
    let mut w = [0; BYTES / 8];
    for (dst, v) in w.iter_mut().zip(input.as_chunks::<8>().0) {
        *dst = u64::from_le_bytes(*v)
    }
    validate(&w, pc)?;
    if w[3..5] != tls
        || !permits(pc, FORMAT.3, 4)
        || !permits(w[2] - 16, 16, 3)
        || tls.iter().any(|a| *a != 0 && !permits(*a, 1, 1))
    {
        return Err(BAD);
    }
    let mut f = Frame::new(pc, w[2]);
    f.tls = w[3];
    f.flags = w[5];
    let e = &w[44..];
    #[cfg(target_arch = "x86_64")]
    {
        f.gs = w[4];
        for (i, j) in ORDER.into_iter().enumerate() {
            f.regs[j] = w[8 + i]
        }
        f.xstate.0.copy_from_slice(e);
    }
    #[cfg(not(target_arch = "x86_64"))]
    f.regs[..31].copy_from_slice(&w[8..39]);
    #[cfg(any(target_arch = "riscv64", target_arch = "loongarch64"))]
    {
        f.regs[31] = w[39];
    }
    #[cfg(target_arch = "aarch64")]
    {
        f.fp.as_flattened_mut().copy_from_slice(&e[..64]);
        f.fpsr = e[64] as u32;
        f.fpcr = (e[64] >> 32) as u32;
    }
    #[cfg(target_arch = "riscv64")]
    {
        f.fp.copy_from_slice(&e[..32]);
        f.fcsr = e[32] as u32;
    }
    #[cfg(target_arch = "loongarch64")]
    {
        f.lasx = 2;
        for (i, r) in f.fp.iter_mut().enumerate() {
            r[0] = e[i]
        }
        for (i, b) in f.fcc.iter_mut().enumerate() {
            *b = ((e[32] >> i) & 1) as u8
        }
        f.fcsr = e[33] as u32;
    }
    let before = f.regs;
    clear_args(&mut f.regs);
    if f.regs != before {
        return Err(BAD);
    }
    for (i, v) in machine::OUTPUTS.into_iter().zip(result) {
        f.regs[i] = v
    }
    Ok(f)
}

/// Opt a fresh thread into the migratable CPU profile before its first run.
/// Never narrow a running thread's vector state.
pub(super) fn baseline(_frame: &mut Frame) {
    #[cfg(target_arch = "loongarch64")]
    {
        _frame.lasx = 2;
    }
}
