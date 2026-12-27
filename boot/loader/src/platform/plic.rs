//! Bind the boot hart's supervisor external context using the interrupt
//! specifier order. Machine contexts occupy indices but are never mapped.
use crate::Result;
use fdt::{Fdt, node::FdtNode};
use glenda_boot_options::hardware::{Plic, Region};

fn matches(n: FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|l| l.all().any(|v| v == name))
}
fn enabled(n: FdtNode<'_, '_>) -> bool {
    n.property("status")
        .is_none_or(|p| matches!(p.as_str(), Some("okay" | "ok")))
}
fn cell(n: FdtNode<'_, '_>, key: &str) -> Result<u32> {
    let v = n.property(key).ok_or("missing PLIC property")?.value;
    Ok(u32::from_be_bytes(
        v.try_into().map_err(|_| "invalid PLIC cell")?,
    ))
}

pub(super) fn bind(fdt: &Fdt<'_>, hart: u64, n: FdtNode<'_, '_>, r: Region) -> Result<Plic> {
    if n.property("interrupt-controller").is_none() || cell(n, "#interrupt-cells")? != 1 {
        return Err("invalid PLIC controller");
    }
    let phandle = cell(n, "phandle")?;
    let ndev = cell(n, "riscv,ndev")?;
    if !(1..=1023).contains(&ndev) || matches!(phandle, 0 | u32::MAX) {
        return Err("invalid PLIC sources");
    }
    let cpus = fdt
        .find_node("/cpus")
        .filter(|n| enabled(*n))
        .ok_or("missing PLIC CPUs")?;
    let mut target = None;
    for cpu in cpus.children().filter(|n| {
        enabled(*n) && n.property("device_type").and_then(|p| p.as_str()) == Some("cpu")
    }) {
        if cpu.property("reg").and_then(|p| p.as_usize()) != Some(hart as usize) {
            continue;
        }
        for intc in cpu
            .children()
            .filter(|n| enabled(*n) && matches(*n, "riscv,cpu-intc"))
        {
            let id = cell(intc, "phandle")?;
            if intc.property("interrupt-controller").is_none()
                || cell(intc, "#interrupt-cells")? != 1
                || matches!(id, 0 | u32::MAX)
                || target.replace(id).is_some()
            {
                return Err("invalid boot CPU interrupt controller");
            }
        }
    }
    let target = target.ok_or("no boot CPU interrupt controller")?;
    for id in [phandle, target] {
        if fdt
            .all_nodes()
            .filter(|n| cell(*n, "phandle") == Ok(id))
            .count()
            != 1
        {
            return Err("duplicate interrupt phandle");
        }
    }
    let data = n
        .property("interrupts-extended")
        .ok_or("missing PLIC contexts")?
        .value;
    if data.len() % 8 != 0 || data.len() > 15872 * 8 {
        return Err("invalid PLIC context size");
    }
    let mut selected = None;
    for (index, row) in data.chunks_exact(8).enumerate() {
        let id = u32::from_be_bytes(row[..4].try_into().unwrap());
        let cause = u32::from_be_bytes(row[4..].try_into().unwrap());
        let parent = fdt
            .find_phandle(id)
            .ok_or("missing PLIC interrupt parent")?;
        if !matches(parent, "riscv,cpu-intc")
            || cell(parent, "#interrupt-cells")? != 1
            || !matches!(cause, 9 | 11 | u32::MAX)
        {
            return Err("unsupported PLIC context");
        }
        if id == target && cause == 9 && selected.replace(index as u64).is_some() {
            return Err("duplicate PLIC supervisor context");
        }
    }
    let i = selected.ok_or("missing PLIC supervisor context")?;
    let part = |offset: u64, bytes: u64| -> Result<Region> {
        if r.pa % 4096 != 0 || offset + bytes > r.bytes {
            return Err("truncated PLIC registers");
        }
        Ok(Region {
            pa: r.pa + offset,
            va: 0,
            bytes,
        })
    };
    Ok(Plic {
        priority: part(0, 4096)?,
        enable: part(0x2000 + i * 128, 128)?,
        context: part(0x200000 + i * 4096, 8)?,
        ndev,
        hart,
    })
}
