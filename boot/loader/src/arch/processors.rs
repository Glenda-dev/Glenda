//! Query the PI protocol while Boot Services are live. AP execution belongs
//! to the kernel; no firmware callback survives ExitBootServices.
use super::{Result, efi};
use arrayvec::ArrayVec;
use core::ptr;
use r_efi::protocols::mp_services as mp;

pub(super) fn enumerate(
    services: &efi::BootServices,
    id: u64,
    x2: bool,
    madt: &[u64],
) -> Result<ArrayVec<u64, 256>> {
    let mut cpus = ArrayVec::new();
    cpus.push(id);
    let mut iface = ptr::null_mut();
    let mut guid = mp::PROTOCOL_GUID;
    // SAFETY: The firmware owns the protocol until ExitBootServices. All
    // output buffers are live and no AP functions are dispatched here.
    unsafe {
        let status = (services.locate_protocol)(&mut guid, ptr::null_mut(), &mut iface);
        if status == efi::Status::NOT_FOUND {
            return Ok(cpus);
        }
        if status.is_error() || iface.is_null() {
            return Err("MP Services lookup");
        }
        let p = iface.cast::<mp::Protocol>();
        let (mut total, mut enabled, mut bsp) = (0, 0, usize::MAX);
        if ((*p).get_number_of_processors)(p, &mut total, &mut enabled).is_error()
            || ((*p).who_am_i)(p, &mut bsp).is_error()
            || bsp >= total
            || !(1..=256).contains(&total)
            || !(1..=total).contains(&enabled)
        {
            return Err("MP Services count");
        }
        for i in 0..total {
            // Older PI versions may not write the extended topology fields.
            let mut info: mp::ProcessorInformation = core::mem::zeroed();
            if ((*p).get_processor_info)(p, i, &mut info).is_error() {
                return Err("MP Services CPU");
            }
            let flags = info.status_flag;
            let hwid = info.processor_id;
            if (flags & mp::PROCESSOR_AS_BSP_BIT != 0) != (i == bsp)
                || (i == bsp && (hwid != id || flags & mp::PROCESSOR_ENABLED_BIT == 0))
            {
                return Err("MP Services BSP mismatch");
            }
            if flags & mp::PROCESSOR_ENABLED_BIT == 0 {
                continue;
            }
            if flags & mp::PROCESSOR_HEALTH_STATUS_BIT == 0
                || hwid >= if x2 { u32::MAX as u64 } else { 255 }
            {
                return Err("invalid enabled APIC ID");
            }
            if i != bsp {
                if cpus.contains(&hwid) {
                    return Err("duplicate APIC ID");
                }
                cpus.push(hwid);
            }
        }
        if cpus.len() != enabled {
            return Err("MP Services enabled count");
        }
    }
    glenda_loader::acpi::match_processors(madt, &cpus)?;
    Ok(cpus)
}
