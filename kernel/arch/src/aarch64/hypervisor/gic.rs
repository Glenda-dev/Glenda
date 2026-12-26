//! VM1 GICv3 MMIO decoder. Only the root owns the source state. List
//! registers are temporary hardware custody, reclaimed on every exit.
use super::*;

const ALL: u32 = u32::MAX;
const ACTIVE: u64 = 1 << 63;
const PENDING: u64 = 1 << 62;

pub(super) fn load(vm: &Vm, id: u64, f: &mut Frame, count: usize) {
    // Hardware-active instances keep their original target and priority.
    // Keep one pending candidate resident. Remaining sources stay pending
    // in the root, even when the hardware list is full.
    if let Some(d) = vm.candidate(id, 255)
        && let Some(lr) = f.lr[..count].iter_mut().find(|lr| **lr == 0)
    {
        *lr = PENDING | 1 << 60 | (d.priority as u64) << 48 | d.intid as u64;
    }
}

pub(super) fn reclaim(vm: &mut Vm, id: u64, f: &mut Frame, old: [u64; 16]) -> Result<()> {
    // Reconcile the outstanding offer against the original snapshot
    // before releasing any old active owner. Deactivating an older level
    // interrupt can immediately make it a higher-priority candidate.
    for (&lr, prev) in f.lr.iter().zip(old) {
        if prev & PENDING != 0 && lr & PENDING == 0 {
            let d = vm
                .candidate(id, 255)
                .filter(|d| d.intid == prev as u32)
                .ok_or("VM1 IRQ changed on CPU")?;
            vm.activate(id, d).map_err(|_| "VM1 IRQ acknowledge")?;
        }
    }
    for (lr, prev) in f.lr.iter_mut().zip(old) {
        if prev == 0 {
            continue;
        }
        let intid = prev as u32;
        if *lr & ACTIVE == 0 {
            if *lr & PENDING == 0 {
                vm.deactivate(id, intid).map_err(|_| "VM1 IRQ deactivate")?;
            }
            *lr = 0;
        }
    }
    Ok(())
}

fn field(vm: &mut Vm, target: u32, intid: u32, field: u32, op: u32, value: u64) -> Result<u64> {
    let mut q = [IrqOp {
        target,
        intid,
        field,
        op,
        value,
    }];
    vm.irq(vm.info()[0], 0, &mut q)
        .map_err(|_| "VM1 GIC source")?;
    Ok(q[0].value)
}

pub(super) fn lines(vm: &mut Vm, levels: u64) -> Result<()> {
    for i in 0..4 {
        field(
            vm,
            ALL,
            if i == 3 { 64 } else { 48 + i },
            5,
            1,
            levels >> i & 1,
        )?;
    }
    Ok(())
}

pub(super) fn sgi(vm: &mut Vm, sender: u64, value: u64) -> Result<()> {
    let intid = (value >> 24 & 15) as u32;
    let others = value >> 40 & 1 != 0;
    if !others && value & (0xff << 48 | 15 << 44 | 0xff << 32 | 0xff << 16) != 0 {
        return Ok(());
    }
    for id in 0..vm.info()[6] {
        if if others {
            id != sender
        } else {
            value >> id & 1 != 0
        } {
            field(vm, id as u32, intid, 6, 2, 1)?;
        }
    }
    Ok(())
}

pub(super) fn mmio(vm: &mut Vm, gpa: u64, width: u64, write: Option<u64>) -> Result<u64> {
    if !matches!(width, 1 | 4 | 8) || !gpa.is_multiple_of(width) {
        return Err("VM1 unaligned GIC register");
    }
    let count = vm.info()[6];
    let op = write.is_some() as u32;
    let value = write.unwrap_or(0);
    let (target, offset) = if (0x0800_0000..0x0801_0000).contains(&gpa) {
        let off = gpa - 0x0800_0000;
        match off {
            0 if width == 4 => {
                return Ok(0x52 & !2 | field(vm, ALL, ALL, 11, op, value >> 1 & 1)? << 1);
            }
            4 if width == 4 => return Ok(0x0048_0007),
            0xffe8 if width == 4 => return Ok(0x30),
            0x6100..0x6800 if matches!(width, 4 | 8) => {
                if off & 4 != 0 {
                    return Ok(0);
                }
                let dest = value & 0xff;
                if op != 0 && (dest >= count || value & !0xff != 0) {
                    return Ok(0);
                }
                return field(vm, ALL, ((off - 0x6000) / 8) as u32, 4, op, dest);
            }
            _ => {}
        }
        (ALL, off)
    } else if (0x080a_0000..0x080a_0000 + count * 0x20000).contains(&gpa) {
        let id = (gpa - 0x080a_0000) >> 17;
        let off = gpa & 0x1ffff;
        match off {
            8 if matches!(width, 4 | 8) => {
                return Ok((id << 32) | (id << 8) | (((id + 1 == count) as u64) << 4));
            }
            12 if width == 4 => return Ok(id),
            20 if width == 4 => return Ok(field(vm, id as u32, ALL, 12, op, value >> 1 & 1)? * 6),
            0xffe8 if width == 4 => return Ok(0x30),
            0..0x10000 => return Ok(0),
            _ => {}
        }
        (id as u32, off - 0x10000)
    } else {
        return Err("VM1 GIC hole");
    };
    let (base, mut key, bits) = match offset {
        0x080..0x100 => (0x080, 9, 1),
        0x100..0x180 => (0x100, 1, 1),
        0x180..0x200 => (0x180, 1, 1),
        0x200..0x280 => (0x200, 8, 1),
        0x280..0x300 => (0x280, 8, 1),
        0x300..0x380 => (0x300, 10, 1),
        0x380..0x400 => (0x380, 10, 1),
        0x400..0x800 => (0x400, 2, 8),
        0xc00..0xd00 => (0xc00, 3, 2),
        _ => return Ok(0),
    };
    if width != 4 && !(bits == 8 && width == 1) {
        return Err("VM1 GIC width");
    }
    let first = (offset - base) * 8 / bits;
    if (target == ALL && !(32..256).contains(&first)) || (target != ALL && first >= 32) {
        return Ok(0);
    }
    let mut ops = [IrqOp {
        target,
        intid: 0,
        field: 0,
        op: 0,
        value: 0,
    }; 32];
    let mut n = 0;
    if write.is_some() && key == 8 {
        key = 6;
    }
    for i in 0..width * 8 / bits {
        let intid = (first + i) as u32;
        let mut v = value >> (i * bits) & ((1 << bits) - 1);
        let mut action = op;
        if op != 0 {
            if key == 9 || (bits == 1 && v == 0) {
                continue;
            }
            if bits == 1 {
                action = if base & 0x80 == 0 { 2 } else { 3 };
            }
            if bits == 2 {
                if matches!(intid, 0..=15 | 27 | 30 | 31) {
                    continue;
                }
                v >>= 1;
            }
            if bits == 8 {
                v &= 0xf8;
            }
        }
        ops[n] = IrqOp {
            target,
            intid,
            field: key,
            op: action,
            value: v,
        };
        n += 1;
    }
    if n == 0 {
        return Ok(0);
    }
    vm.irq(vm.info()[0], 0, &mut ops[..n])
        .map_err(|_| "VM1 GIC batch")?;
    let mut out = 0;
    if op == 0 {
        for (i, q) in ops[..n].iter().enumerate() {
            out |= q.value << (i as u64 * bits + (bits == 2) as u64);
        }
    }
    Ok(out)
}
