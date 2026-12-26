//! Handover of the bounded, drained Unix control plane. The syscall proxy
//! cannot enter the private leaf method. No local handle is serialized.
use super::{BANK, Relaxed};

pub(in super::super) fn handover(
    stage: u64,
    mode: u64,
    buf: &mut [u8],
) -> Result<(), &'static str> {
    let bank = BANK.get().ok_or("missing native Unix services")?;
    if !matches!(stage, 4 | 5)
        || !matches!(mode, 1 | 2)
        || buf.len() != 16384
        || bank.node.is_none()
        || bank.owner.load(Relaxed) != 0
        || bank.active.load(Relaxed) != 0
    {
        return Err("control handover gate");
    }
    // SAFETY: Resident calls are serialized. The record uses the bounded
    // syscall loan only while no other leaf is active. Do not hold a Rust
    // reference across a leaf call.
    let loan = bank.loan as *mut u8;
    if mode == 1 {
        buf.fill(0);
        buf[..8].copy_from_slice(&0x231434e47u64.to_le_bytes());
        buf[8..16].copy_from_slice(&stage.to_le_bytes());
    } else if buf[..8] != 0x231434e47u64.to_le_bytes() || buf[8..16] != stage.to_le_bytes() {
        return Err("Unix control state version");
    }
    // SAFETY: The local caller's buffer is distinct from the leaf loan.
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr(), loan, buf.len());
    }
    let roles = if mode == 1 { [8, 9, 13] } else { [13, 9, 8] };
    let mut result = Ok(());
    for role in roles {
        let status = bank.forward(0, role, 191, [stage, mode, 0, 0]);
        if status != 0 {
            crate::platform::log(format_args!(
                "GLENDA:WEB control rejected service={role} stage={stage} mode={mode} code={}",
                status as i64
            ));
            result = Err("Unix control state transfer");
            break;
        }
    }
    // SAFETY: All callees have returned. Scratch words are local even on
    // successful export and must never reach the wire.
    unsafe {
        if mode == 1 && result.is_ok() {
            core::ptr::copy_nonoverlapping(loan, buf.as_mut_ptr(), buf.len());
            buf[16368..].fill(0);
        }
        core::ptr::write_bytes(loan, 0, buf.len());
    }
    result
}

pub(in super::super) fn poll_bound(fd: u64, mask: u64) -> u64 {
    let Some(bank) = BANK.get() else {
        return super::error(38);
    };
    if bank.node.is_none() || bank.owner.load(Relaxed) != 0 || fd >= 128 || mask > u32::MAX as u64 {
        return super::error(13);
    }
    bank.forward(0, 9, 192, [fd, mask, 0, 0])
}
