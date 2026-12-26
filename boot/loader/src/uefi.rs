//! All firmware pointers and protocol calls stay in this module.
//! Successful page allocations are intentionally retained at handoff. Their
//! ownership is described by GBI1, or reserved until reclaimed by the kernel.

pub(crate) mod fabric;
use core::{mem::size_of, ptr, slice};
#[cfg(target_arch = "loongarch64")]
use glenda_loader::la_efi as r_efi;
use glenda_loader::{PAGE, Result, pages};
use r_efi::{
    efi,
    protocols::{file, loaded_image, simple_file_system},
};

pub struct Boot<'fw> {
    pub services: &'fw efi::BootServices,
    image: efi::Handle,
}

impl<'fw> Boot<'fw> {
    /// # Safety
    /// The system table and image handle must be the current UEFI application's
    /// live arguments. All calls must be serialized on the firmware boot CPU.
    pub unsafe fn start(image: efi::Handle, table: &'fw efi::SystemTable) -> Result<Self> {
        // SAFETY: Entry arguments are live until ExitBootServices succeeds.
        let services = unsafe { table.boot_services.as_ref() }.ok_or("no boot services")?;
        // SAFETY: Timeout zero disarms the watchdog. No message is supplied.
        if unsafe { (services.set_watchdog_timer)(0, 0, 0, ptr::null_mut()) }.is_error() {
            return Err("cannot disarm firmware watchdog");
        }
        Ok(Self { services, image })
    }

    /// A graphical boot manager may store binary private data here. Only
    /// consume a NUL-terminated UTF-16 command line with printable ASCII.
    pub fn load_options(&self, out: &mut [u8; glenda_boot_options::MAX + 1]) -> Result<usize> {
        let mut guid = loaded_image::PROTOCOL_GUID;
        let mut loaded = ptr::null_mut();
        // SAFETY: UEFI owns this protocol and its associated LoadOptions
        // bytes until the application exits boot services. Byte reads avoid
        // assuming an alignment for that opaque optional data.
        let bytes = unsafe {
            if (self.services.handle_protocol)(self.image, &mut guid, &mut loaded).is_error()
                || loaded.is_null()
            {
                return Err("no loaded image protocol");
            }
            let image = &*loaded.cast::<loaded_image::Protocol>();
            let len = image.load_options_size as usize;
            if image.load_options.is_null() || len < 2 || !len.is_multiple_of(2) {
                return Ok(0);
            }
            if len > 4096 {
                return Err("oversized EFI load options");
            }
            slice::from_raw_parts(image.load_options.cast::<u8>(), len)
        };
        if !bytes.ends_with(&[0, 0]) {
            return Ok(0);
        }
        let mut n = 0;
        for pair in bytes[..bytes.len() - 2].chunks_exact(2) {
            if pair[1] != 0 || !(0x20..=0x7e).contains(&pair[0]) {
                return Ok(0);
            }
            if n >= out.len() {
                return Err("oversized EFI command line");
            }
            out[n] = pair[0];
            n += 1;
        }
        // An EFI shell includes argv[0] in the optional string.
        let line = core::str::from_utf8(&out[..n]).map_err(|_| "EFI options")?;
        let skip = line
            .split_ascii_whitespace()
            .next()
            .filter(|p| {
                p.as_bytes()
                    .last_chunk::<4>()
                    .is_some_and(|x| x.eq_ignore_ascii_case(b".efi"))
            })
            .map_or(0, |p| {
                n - line[line.find(p).unwrap_or(0) + p.len()..]
                    .trim_start()
                    .len()
            });
        out.copy_within(skip..n, 0);
        Ok(n - skip)
    }

    pub fn nonce(&self) -> Result<u64> {
        let mut count = 0;
        // SAFETY: Firmware writes a single u64 into a local output slot.
        let status = unsafe { (self.services.get_next_monotonic_count)(&mut count) };
        if status.is_error() {
            return Err("cannot read firmware monotonic count");
        }
        // The count distinguishes boots with persistent NVRAM. The hardware
        // clock also varies for ephemeral QEMU VARS. This value conveys no trust.
        Ok((count.rotate_left(32) ^ crate::arch::ticks()).max(1))
    }

    pub fn allocate(&self, bytes: u64) -> Result<&'static mut [u8]> {
        self.allocate_below(bytes, u64::MAX)
    }
    pub fn allocate_below(&self, bytes: u64, limit: u64) -> Result<&'static mut [u8]> {
        let size = pages(bytes)?;
        if size == 0 || size > isize::MAX as u64 {
            return Err("invalid firmware allocation size");
        }
        let mut base = if limit == u64::MAX { 0 } else { limit };
        // SAFETY: UEFI returns exclusive ownership of an identity-mapped
        // contiguous allocation. The application never frees or reuses it.
        unsafe {
            let status = (self.services.allocate_pages)(
                if limit == u64::MAX {
                    efi::ALLOCATE_ANY_PAGES
                } else {
                    efi::ALLOCATE_MAX_ADDRESS
                },
                efi::LOADER_DATA,
                (size / PAGE) as usize,
                &mut base,
            );
            if status.is_error()
                || base == 0
                || !base.is_multiple_of(PAGE)
                || base.checked_add(size).is_none_or(|end| end - 1 > limit)
            {
                return Err("firmware page allocation failed");
            }
            let addr = base as *mut u8;
            addr.write_bytes(0, size as usize);
            Ok(slice::from_raw_parts_mut(addr, size as usize))
        }
    }

    /// Open a file in the loader's own ESP. No absolute paths, separators,
    /// dot components or UTF-16 substitutions can originate in the manifest.
    pub fn read(&self, name: &str, limit: u64) -> Result<&'static [u8]> {
        let mut root = ptr::null_mut();
        let mut file = ptr::null_mut();
        let mut path = [0u16; 32];
        let prefix = b"\\Glenda\\";
        if name.is_empty()
            || name.len() >= path.len() - prefix.len()
            || name.starts_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.')
        {
            return Err("invalid ESP filename");
        }
        for (dst, src) in path.iter_mut().zip(prefix.iter().chain(name.as_bytes())) {
            *dst = u16::from(*src);
        }
        // SAFETY: LoadedImage identifies the ESP device of this application.
        // Each protocol is used only with its paired GUID and checked for a
        // successful non-null output. Close both handles before exiting UEFI.
        unsafe {
            let mut guid = loaded_image::PROTOCOL_GUID;
            let mut loaded = ptr::null_mut();
            let handle = self.services.handle_protocol;
            if handle(self.image, &mut guid, &mut loaded).is_error() || loaded.is_null() {
                return Err("no loaded image protocol");
            }
            let device = (*loaded.cast::<loaded_image::Protocol>()).device_handle;
            let mut guid = simple_file_system::PROTOCOL_GUID;
            let mut fs = ptr::null_mut();
            if handle(device, &mut guid, &mut fs).is_error() || fs.is_null() {
                return Err("ESP not found");
            }
            let fs = fs.cast::<simple_file_system::Protocol>();
            if ((*fs).open_volume)(fs, &mut root).is_error() || root.is_null() {
                return Err("cannot open ESP");
            }
            let status = ((*root).open)(root, &mut file, path.as_mut_ptr(), file::MODE_READ, 0);
            ((*root).close)(root);
            if status.is_error() || file.is_null() {
                return Err("boot file missing on ESP");
            }
            let result = self.read_file(file, limit);
            ((*file).close)(file);
            result
        }
    }

    unsafe fn read_file(&self, file: *mut file::Protocol, limit: u64) -> Result<&'static [u8]> {
        let mut size = 0;
        // SAFETY: The caller retains the live file handle. Position and read
        // use local outputs. Each EFI read is limited to the remaining buffer.
        unsafe {
            if ((*file).set_position)(file, u64::MAX).is_error()
                || ((*file).get_position)(file, &mut size).is_error()
                || ((*file).set_position)(file, 0).is_error()
                || !(1..=limit).contains(&size)
            {
                return Err("invalid boot file size");
            }
            let buffer = &mut self.allocate(size)?[..size as usize];
            let mut offset = 0;
            while offset < buffer.len() {
                let tail = &mut buffer[offset..];
                let mut count = tail.len();
                let status = ((*file).read)(file, &mut count, tail.as_mut_ptr().cast());
                if status.is_error() || count == 0 || count > tail.len() {
                    return Err("short read from ESP");
                }
                offset += count;
            }
            Ok(buffer)
        }
    }

    /// Obtain the device tree from the firmware configuration tables.
    ///
    /// # Safety
    /// The table must still be live. The firmware owns the returned storage
    /// until ExitBootServices. The caller must retain a private copy.
    #[cfg(not(any(target_arch = "x86_64", target_arch = "loongarch64")))]
    pub unsafe fn dtb(table: &'fw efi::SystemTable) -> Result<&'fw [u8]> {
        if table.configuration_table.is_null() || table.number_of_table_entries > 65536 {
            return Err("missing configuration tables");
        }
        // SAFETY: The UEFI table count bounds the firmware array. The trusted
        // firmware guarantees that a DTB entry covers its declared total size.
        unsafe {
            let tables =
                slice::from_raw_parts(table.configuration_table, table.number_of_table_entries);
            let dtb = tables
                .iter()
                .find(|t| t.vendor_guid == efi::DTB_TABLE_GUID)
                .ok_or("UEFI did not provide a device tree")?
                .vendor_table
                .cast::<u8>();
            if dtb.is_null() || dtb.cast::<u32>().read_unaligned().to_be() != 0xd00d_feed {
                return Err("invalid DTB signature");
            }
            let bytes = dtb.add(4).cast::<u32>().read_unaligned().to_be() as usize;
            if !(40..=16 << 20).contains(&bytes) {
                return Err("invalid DTB size");
            }
            Ok(slice::from_raw_parts(dtb, bytes))
        }
    }

    /// Consume the last access to firmware. After the first exit attempt,
    /// retry only GetMemoryMap and ExitBootServices, on the same allocation.
    pub fn exit(self) -> Result<impl Iterator<Item = efi::MemoryDescriptor>> {
        let map = self.allocate(1 << 20)?;
        let get = self.services.get_memory_map;
        let exit = self.services.exit_boot_services;
        for _ in 0..4 {
            let (mut len, mut key, mut stride, mut revision) = (map.len(), 0, 0, 0);
            // SAFETY: The preallocated page-aligned buffer is exclusively
            // writable. Metadata is validated before reading any descriptor.
            let status = unsafe {
                get(
                    &mut len,
                    map.as_mut_ptr().cast(),
                    &mut key,
                    &mut stride,
                    &mut revision,
                )
            };
            if status.is_error()
                || len == 0
                || len > map.len()
                || stride < size_of::<efi::MemoryDescriptor>()
                || !len.is_multiple_of(stride)
                || revision != efi::MEMORY_DESCRIPTOR_VERSION
            {
                return Err("invalid final UEFI memory map");
            }
            // SAFETY: No firmware calls or allocations intervened since get().
            let result = unsafe { exit(self.image, key) };
            if result == efi::Status::INVALID_PARAMETER {
                continue;
            }
            if result != efi::Status::SUCCESS {
                return Err("ExitBootServices failed");
            }
            return Ok(map[..len].chunks_exact(stride).map(|chunk| {
                // SAFETY: The firmware stride covers the full v1 C record.
                unsafe {
                    chunk
                        .as_ptr()
                        .cast::<efi::MemoryDescriptor>()
                        .read_unaligned()
                }
            }));
        }
        Err("firmware map key repeatedly changed")
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "loongarch64"))]
pub fn rsdp(system: &efi::SystemTable) -> Result<&[u8]> {
    if system.configuration_table.is_null() || system.number_of_table_entries > 65536 {
        return Err("no ACPI configuration tables");
    }
    // SAFETY: The firmware keeps the configuration array and its ACPI 2.0
    // descriptor live until ExitBootServices. Only the RSDP is copied.
    let rsdp = unsafe {
        let tables =
            slice::from_raw_parts(system.configuration_table, system.number_of_table_entries);
        let ptr = tables
            .iter()
            .find(|t| t.vendor_guid == efi::ACPI_20_TABLE_GUID)
            .ok_or("missing ACPI 2.0")?
            .vendor_table;
        if ptr.is_null() {
            return Err("null ACPI root");
        }
        slice::from_raw_parts(ptr.cast::<u8>(), 36)
    };
    glenda_loader::amd64::check_rsdp(rsdp)?;
    Ok(rsdp)
}

#[cfg(any(target_arch = "x86_64", target_arch = "loongarch64"))]
pub fn devices(services: &efi::BootServices) -> Result<[Option<u64>; 3]> {
    use r_efi::protocols::pci_io as pci;
    let mut result = [None; 3];
    let mut guid = pci::PROTOCOL_GUID;
    let mut count = 0;
    let mut list = ptr::null_mut();
    // SAFETY: The firmware owns the protocol handles. Each out pointer refers
    // to a local value of the size specified by EFI_PCI_IO_PROTOCOL.
    unsafe {
        if (services.locate_handle_buffer)(
            efi::BY_PROTOCOL,
            &mut guid,
            ptr::null_mut(),
            &mut count,
            &mut list,
        )
        .is_error()
            || list.is_null()
            || count > 4096
        {
            return Err("PCI discovery failed");
        }
        for &handle in slice::from_raw_parts(list, count) {
            let mut interface = ptr::null_mut();
            if (services.handle_protocol)(handle, &mut guid, &mut interface).is_error()
                || interface.is_null()
            {
                return Err("PCI protocol unavailable");
            }
            let io = interface.cast::<pci::Protocol>();
            let (mut seg, mut bus, mut dev, mut fun) = (0, 0, 0, 0);
            if ((*io).get_location)(io, &mut seg, &mut bus, &mut dev, &mut fun).is_error() {
                return Err("invalid PCI location");
            }
            if (seg, bus, fun) != (0, 0, 0)
                || (!matches!(dev, 4 | 5) && !(cfg!(target_arch = "loongarch64") && dev == 6))
            {
                continue;
            }
            let mut config = [0u8; 256];
            if ((*io).pci.read)(
                io,
                pci::WIDTH_UINT8,
                0,
                config.len(),
                config.as_mut_ptr().cast(),
            )
            .is_error()
            {
                return Err("PCI config read failed");
            }
            let expected = match dev {
                4 => 0x1042,
                5 => 0x1041,
                _ => 0x1044,
            };
            let base = glenda_loader::amd64::bar4(&config, expected)?;
            if result[dev - 4].replace(base).is_some() {
                return Err("duplicate PCI slot");
            }
            // Decode memory, allow bus mastering and suppress legacy INTx.
            // Both drivers poll their private split queues.
            let mut command = u16::from_le_bytes([config[4], config[5]]) | 0x406;
            if ((*io).pci.write)(
                io,
                pci::WIDTH_UINT16,
                4,
                1,
                ptr::from_mut(&mut command).cast(),
            )
            .is_error()
            {
                return Err("PCI command rejected");
            }
        }
        (services.free_pool)(list.cast());
    }
    Ok(result)
}
