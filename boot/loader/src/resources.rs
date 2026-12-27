//! Group overlapping register pages without conflating individual byte views.
//! Every page is mapped only once. Only the trusted provider sees shared pages.
use crate::{
    PAGE, Result,
    memory::{MMIO, READ, Region, WRITE},
};
use arrayvec::ArrayVec;
use glenda_boot_options::hardware::{APERTURE, Inventory, LIMIT, Region as View};

pub(crate) fn map(
    mut inventory: Inventory,
    bits: u8,
    dest: &mut [u8],
    nonce: u64,
    mut add: impl FnMut(Region) -> Result<()>,
) -> Result<()> {
    if !(32..=56).contains(&bits) {
        return Err("invalid resource address width");
    }
    let mut spans = ArrayVec::<(u64, u64, u32), 19>::new();
    for view in inventory.regions() {
        let (lo, bytes) = view.pages()?;
        if lo + bytes > 1 << bits {
            return Err("out of range device page");
        }
        let flags = if view == inventory.rtc {
            READ
        } else {
            READ | WRITE
        };
        spans
            .try_push((lo, lo + bytes, flags))
            .map_err(|_| "too many device views")?;
    }
    spans.sort_unstable();
    let mut pages = ArrayVec::<Region, 19>::new();
    let mut next = APERTURE;
    for &(start, end, flags) in &spans {
        if let Some(prev) = pages.last_mut()
            && start < prev.pa + prev.bytes
        {
            if flags != prev.flags {
                return Err("device page has conflicting rights");
            }
            if end > prev.pa + prev.bytes {
                next += end - prev.pa - prev.bytes;
                prev.bytes = end - prev.pa;
            }
        } else {
            pages.push(Region::new(start, next, end - start, MMIO, flags));
            next += end - start;
        }
        if next > LIMIT {
            return Err("device aperture exhausted");
        }
    }
    let translate = |r: &mut View| -> Result<()> {
        if r.bytes == 0 {
            return Ok(());
        }
        let p = pages
            .iter()
            .find(|p| p.pa <= r.pa && r.pa + r.bytes <= p.pa + p.bytes)
            .ok_or("unmapped device")?;
        r.va = p.va + (r.pa - p.pa);
        Ok(())
    };
    translate(&mut inventory.rtc)?;
    translate(&mut inventory.sleep)?;
    if let Some(p) = &mut inventory.plic {
        translate(&mut p.priority)?;
        translate(&mut p.enable)?;
        translate(&mut p.context)?;
    }
    for x in inventory
        .rng_msix
        .iter_mut()
        .chain(inventory.block_msix.iter_mut())
    {
        translate(&mut x.config)?;
        translate(&mut x.table)?;
        translate(&mut x.pending)?;
    }
    for dev in inventory.devices.iter_mut().flatten() {
        for cap in &mut dev.regions {
            translate(cap)?;
        }
    }
    inventory.encode(nonce, dest)?;
    // Dedicated, non-delegable pages. Contexts are sparse; mapping an
    // enclosing range would also expose machine-mode claim registers.
    for view in inventory.extra_context_pages() {
        if view.pa + PAGE > 1 << bits
            || pages
                .iter()
                .any(|p| p.pa <= view.pa && view.pa < p.pa + p.bytes)
        {
            return Err("overlapping PLIC page");
        }
        add(Region::new(view.pa, view.va, PAGE, MMIO, READ | WRITE))?;
    }
    for p in pages {
        debug_assert_eq!(p.va % PAGE, 0);
        add(p)?;
    }
    Ok(())
}
