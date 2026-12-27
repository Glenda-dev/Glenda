//! LP64 UEFI table prefixes for LoongArch. r-efi 7 rejects this target.
//! Keep uncalled slots opaque, and compare offsets with r-efi in host tests.
pub mod efi {
    use core::ffi::c_void;
    pub type Handle = *mut c_void;
    #[repr(C)]
    #[derive(PartialEq, Eq)]
    pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);
    pub const ACPI_20_TABLE_GUID: Guid = Guid(
        0x8868e871,
        0xe4f1,
        0x11d3,
        [0xbc, 0x22, 0, 0x80, 0xc7, 0x3c, 0x88, 0x81],
    );
    pub const ALLOCATE_ANY_PAGES: u32 = 0;
    pub const ALLOCATE_MAX_ADDRESS: u32 = 1;
    pub const BY_PROTOCOL: u32 = 2;
    pub const LOADER_DATA: u32 = 2;
    pub const CONVENTIONAL_MEMORY: u32 = 7;
    pub const MEMORY_WB: u64 = 8;
    pub const MEMORY_RUNTIME: u64 = 1 << 63;
    pub const MEMORY_NV: u64 = 1 << 15;
    pub const MEMORY_SP: u64 = 1 << 18;
    pub const MEMORY_DESCRIPTOR_VERSION: u32 = 1;
    #[repr(transparent)]
    #[derive(PartialEq, Eq)]
    pub struct Status(usize);
    impl Status {
        pub const SUCCESS: Self = Self(0);
        pub const INVALID_PARAMETER: Self = Self((1 << 63) | 2);
        pub const NOT_FOUND: Self = Self((1 << 63) | 14);
        pub fn is_error(self) -> bool {
            self.0 >> 63 != 0
        }
    }
    #[repr(C)]
    pub struct MemoryDescriptor {
        pub r#type: u32,
        pub physical_start: u64,
        pub virtual_start: u64,
        pub number_of_pages: u64,
        pub attribute: u64,
    }
    #[repr(C)]
    pub struct ConfigurationTable {
        pub vendor_guid: Guid,
        pub vendor_table: Handle,
    }
    #[repr(C)]
    pub struct TextOutput {
        reset: usize,
        pub output_string: unsafe extern "C" fn(*mut Self, *mut u16) -> Status,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct Time {
        pub year: u16,
        pub month: u8,
        pub day: u8,
        pub hour: u8,
        pub minute: u8,
        pub second: u8,
        pub pad1: u8,
        pub nanosecond: u32,
        pub timezone: i16,
        pub daylight: u8,
        pub pad2: u8,
    }
    #[repr(C)]
    pub struct RuntimeServices {
        header: [usize; 3],
        pub get_time: unsafe extern "C" fn(*mut Time, *mut core::ffi::c_void) -> Status,
    }
    #[repr(C)]
    pub struct SystemTable {
        reserved: [usize; 8],
        pub con_out: *mut TextOutput,
        standard_error: [usize; 2],
        pub runtime_services: *mut RuntimeServices,
        pub boot_services: *mut BootServices,
        pub number_of_table_entries: usize,
        pub configuration_table: *mut ConfigurationTable,
    }
    #[repr(C)]
    pub struct BootServices {
        header_tpl: [usize; 5],
        pub allocate_pages: unsafe extern "C" fn(u32, u32, usize, *mut u64) -> Status,
        free_pages: usize,
        pub get_memory_map: unsafe extern "C" fn(
            *mut usize,
            *mut MemoryDescriptor,
            *mut usize,
            *mut usize,
            *mut u32,
        ) -> Status,
        allocate_pool: usize,
        pub free_pool: unsafe extern "C" fn(Handle) -> Status,
        events_install: [usize; 9],
        pub handle_protocol: unsafe extern "C" fn(Handle, *mut Guid, *mut Handle) -> Status,
        reserved_notify_locate: [usize; 3],
        pub locate_device_path: unsafe extern "C" fn(
            *mut Guid,
            *mut *mut super::protocols::device_path::Protocol,
            *mut Handle,
        ) -> Status,
        install_load_exit: [usize; 5],
        pub exit_boot_services: unsafe extern "C" fn(Handle, usize) -> Status,
        pub get_next_monotonic_count: unsafe extern "C" fn(*mut u64) -> Status,
        stall: usize,
        pub set_watchdog_timer: unsafe extern "C" fn(usize, u64, usize, *mut u16) -> Status,
        controller_protocols: [usize; 6],
        pub locate_handle_buffer:
            unsafe extern "C" fn(u32, *mut Guid, Handle, *mut usize, *mut *mut Handle) -> Status,
    }
}
pub mod protocols {
    pub mod device_path {
        use super::super::efi::*;
        pub const PROTOCOL_GUID: Guid = Guid(
            0x09576e91,
            0x6d3f,
            0x11d2,
            [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
        );
        #[repr(C)]
        pub struct Protocol {
            header: [u8; 4],
        }
    }
    pub mod pci_io {
        use super::super::efi::*;
        pub const PROTOCOL_GUID: Guid = Guid(
            0x4cf5b200,
            0x68b8,
            0x4ca5,
            [0x9e, 0xec, 0xb2, 0x3e, 0x3f, 0x50, 2, 0x9a],
        );
        pub const WIDTH_UINT8: u32 = 0;
        pub const WIDTH_UINT16: u32 = 1;
        type Access = unsafe extern "C" fn(*mut Protocol, u32, u32, usize, Handle) -> Status;
        #[repr(C)]
        pub struct ConfigAccess {
            pub read: Access,
            pub write: Access,
        }
        #[repr(C)]
        pub struct Protocol {
            io_mem: [usize; 6],
            pub pci: ConfigAccess,
            dma: [usize; 6],
            pub get_location: unsafe extern "C" fn(
                *mut Self,
                *mut usize,
                *mut usize,
                *mut usize,
                *mut usize,
            ) -> Status,
            attributes: usize,
            pub get_bar_attributes:
                unsafe extern "C" fn(*mut Self, u8, *mut u64, *mut Handle) -> Status,
        }
    }
    pub mod file {
        use super::super::efi::*;
        pub const MODE_READ: u64 = 1;
        #[repr(C)]
        pub struct Protocol {
            revision: u64,
            pub open: unsafe extern "C" fn(*mut Self, *mut *mut Self, *mut u16, u64, u64) -> Status,
            pub close: unsafe extern "C" fn(*mut Self) -> Status,
            delete: usize,
            pub read: unsafe extern "C" fn(*mut Self, *mut usize, Handle) -> Status,
            write: usize,
            pub get_position: unsafe extern "C" fn(*mut Self, *mut u64) -> Status,
            pub set_position: unsafe extern "C" fn(*mut Self, u64) -> Status,
        }
    }
    pub mod loaded_image {
        use super::super::efi::*;
        pub const PROTOCOL_GUID: Guid = Guid(
            0x5b1b31a1,
            0x9562,
            0x11d2,
            [0x8e, 0x3f, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
        );
        #[repr(C)]
        pub struct Protocol {
            header: [usize; 3],
            pub device_handle: Handle,
            _file_path_and_reserved: [usize; 2],
            pub load_options_size: u32,
            pub load_options: *mut core::ffi::c_void,
        }
    }
    pub mod simple_file_system {
        use super::super::efi::*;
        pub const PROTOCOL_GUID: Guid = Guid(
            0x964e5b22,
            0x6459,
            0x11d2,
            [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
        );
        #[repr(C)]
        pub struct Protocol {
            revision: u64,
            pub open_volume:
                unsafe extern "C" fn(*mut Self, *mut *mut super::file::Protocol) -> Status,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{efi, protocols};
    use core::mem::{offset_of, size_of};
    #[test]
    fn firmware_offsets() {
        macro_rules! compare {
            ($module:ident::$name:ident, $($field:ident),*)=>{
                $(assert_eq!(offset_of!($module::$name,$field),offset_of!(r_efi::$module::$name,$field));)*
            }
        }
        compare!(
            efi::SystemTable,
            con_out,
            runtime_services,
            boot_services,
            number_of_table_entries,
            configuration_table
        );
        compare!(efi::RuntimeServices, get_time);
        compare!(
            efi::Time,
            year,
            month,
            day,
            hour,
            minute,
            second,
            pad1,
            nanosecond,
            timezone,
            daylight,
            pad2
        );
        assert_eq!(size_of::<efi::Time>(), size_of::<r_efi::efi::Time>());
        assert_eq!(
            offset_of!(efi::TextOutput, output_string),
            offset_of!(
                r_efi::protocols::simple_text_output::Protocol,
                output_string
            )
        );
        compare!(
            efi::BootServices,
            allocate_pages,
            get_memory_map,
            handle_protocol,
            locate_device_path,
            exit_boot_services,
            get_next_monotonic_count,
            set_watchdog_timer,
            free_pool,
            locate_handle_buffer
        );
        compare!(
            efi::MemoryDescriptor,
            physical_start,
            number_of_pages,
            attribute
        );
        assert_eq!(
            size_of::<efi::MemoryDescriptor>(),
            size_of::<r_efi::efi::MemoryDescriptor>()
        );
        macro_rules! protocol {
            ($name:ident, $($field:ident),*)=>{
                $(assert_eq!(offset_of!(protocols::$name::Protocol,$field),offset_of!(r_efi::protocols::$name::Protocol,$field));)*
            }
        }
        protocol!(file, open, close, read, get_position, set_position);
        protocol!(pci_io, pci, get_location, get_bar_attributes);
        protocol!(loaded_image, device_handle, load_options_size, load_options);
        protocol!(simple_file_system, open_volume);
    }
}
