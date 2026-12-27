//! ACPI snapshots are consumed before firmware exit, while identity mapped.
use super::{Boot, efi, ptr, size_of, slice};
use glenda_loader::{
    Result,
    acpi::{self, Tables},
    platform::Isa,
};

pub(crate) fn discover<'a>(
    services: &efi::BootServices,
    system: &'a efi::SystemTable,
    isa: Isa,
    bits: u8,
    allowed: u8,
) -> Result<(&'a [u8], Tables)> {
    if system.configuration_table.is_null() || system.number_of_table_entries > 65536 {
        return Err("no EFI configuration tables");
    }
    // SAFETY: The live UEFI system table owns the configuration array.
    let entries = unsafe {
        slice::from_raw_parts(system.configuration_table, system.number_of_table_entries)
    };
    let mut roots = entries
        .iter()
        .filter(|t| t.vendor_guid == efi::ACPI_20_TABLE_GUID);
    let root = roots.next().ok_or("missing ACPI 2.0")?.vendor_table as u64;
    if roots.next().is_some() {
        return Err("duplicate RSDP");
    }
    let map = Boot {
        services,
        image: ptr::null_mut(),
    }
    .allocate(1 << 20)?;
    let (mut len, mut key, mut stride, mut version) = (map.len(), 0, 0, 0);
    // SAFETY: The allocated buffer is exclusive, writable and page aligned.
    let status = unsafe {
        (services.get_memory_map)(
            &mut len,
            map.as_mut_ptr().cast(),
            &mut key,
            &mut stride,
            &mut version,
        )
    };
    if status.is_error()
        || len == 0
        || len > map.len()
        || stride < size_of::<efi::MemoryDescriptor>()
        || !len.is_multiple_of(stride)
        || version != efi::MEMORY_DESCRIPTOR_VERSION
    {
        return Err("ACPI memory map");
    }
    acpi::parse_for_devices(root, isa, bits, allowed, |addr, n| {
        let regions = map[..len].chunks_exact(stride).map(|b| {
            // SAFETY: The stride includes the entire EFI descriptor.
            let d = unsafe { b.as_ptr().cast::<efi::MemoryDescriptor>().read_unaligned() };
            (d.r#type, d.physical_start, d.number_of_pages)
        });
        acpi::readable(addr, n, bits, regions)?;
        // SAFETY: Only ACPI reclaim/NVS pages are accepted and no allocation or
        // firmware call intervenes. The root is copied before ExitBootServices.
        Ok(unsafe { slice::from_raw_parts(addr as *const u8, n) })
    })
}
