//! EFI PCI I/O discovery is read-only. Re-enumerate and verify the complete
//! authorized set before enabling memory decoding or bus mastering.
use core::{ptr, slice};
use glenda_boot_options::hardware::{Device, IDS, Inventory, Msix, PCI, Region};
#[cfg(target_arch = "loongarch64")]
use glenda_loader::la_efi as r_efi;
use glenda_loader::{
    Result,
    acpi::{BlockPolicy, Ecam},
    amd64::{virtio_slot, virtio_with_irq},
};
use r_efi::{
    efi,
    protocols::{device_path, loaded_image, pci_io as pci},
};

#[cfg(any(target_arch = "x86_64", target_arch = "loongarch64"))]
use glenda_loader::{acpi::Tables, platform::Isa};

fn block_policy(allowed: u8) -> BlockPolicy {
    if cfg!(any(target_arch = "x86_64", target_arch = "loongarch64")) {
        BlockPolicy::configured(allowed)
    } else {
        // FDT discovery only hands off devices, never PCI interrupt grants.
        BlockPolicy::Off
    }
}

/// Local to EFI. An omitted record is still compared on the final read-only
/// enumeration, but is never mapped, encoded in GHW1, or given to a driver.
#[derive(Default)]
pub(crate) struct BlockChoice {
    pub reason: Option<&'static str>,
    omitted: Option<Msix>,
}

type Devices = [Option<Device>; 3];

fn location([seg, bus, dev, fun]: [usize; 4], ecam: &[Ecam]) -> Result<u32> {
    if seg > 0xffff || bus > 255 || dev > 31 || fun > 7 {
        return Err("invalid PCI location");
    }
    if !ecam.is_empty()
        && ecam
            .iter()
            .filter(|e| e.segment == seg as u16 && (e.first..=e.last).contains(&(bus as u8)))
            .count()
            != 1
    {
        return Err("unmatched PCI segment or bus");
    }
    Ok(((seg << 16) | (bus << 8) | (dev << 3) | fun) as u32)
}

/// The protocol pointer is used only in the same synchronous boot phase.
/// Keeping it generic lets host tests check policy and write ordering.
pub(crate) struct Plan<T: Copy> {
    devices: Devices,
    msix: [Option<Msix>; 3],
    probe: [bool; 3],
    targets: [Option<(T, u16)>; 3],
    allowed: u8,
}

impl<T: Copy> Plan<T> {
    pub(crate) fn new(allowed: u8) -> Result<Self> {
        if allowed & !7 != 0 {
            return Err("invalid PCI allow mask");
        }
        Ok(Self {
            devices: [None; 3],
            msix: [None; 3],
            probe: [false; 3],
            targets: [None; 3],
            allowed,
        })
    }

    pub(crate) fn for_firmware(allowed: u8) -> Result<Self> {
        let mut plan = Self::new(allowed)?;
        plan.probe[0] = block_policy(allowed) != BlockPolicy::Off;
        plan.probe[2] = cfg!(target_arch = "x86_64") && option_env!("GLENDA_RNG_MSIX") == Some("1");
        Ok(plan)
    }

    pub(crate) fn consider(
        &mut self,
        handle: T,
        config: &[u8; 256],
        pos: [usize; 4],
        ecam: &[Ecam],
        descriptor: impl FnMut(u8) -> Result<[u8; 46]>,
    ) -> Result<()> {
        let Some(slot) = virtio_slot(config[..4].try_into().unwrap()) else {
            return Ok(());
        };
        if self.allowed & (1 << slot) == 0 {
            return Ok(());
        }
        if self.devices[slot].is_some() {
            return Err("ambiguous VirtIO PCI function");
        }
        let bdf = location(pos, ecam)?;
        let (d, mut irq) = virtio_with_irq(config, bdf, descriptor, self.probe[slot])?;
        if let Some(x) = &mut irq {
            if !ecam.is_empty() {
                let e = ecam
                    .iter()
                    .find(|e| {
                        u32::from(e.segment) == bdf >> 16
                            && (e.first..=e.last).contains(&((bdf >> 8) as u8))
                    })
                    .ok_or("missing MSI-X ECAM")?;
                let pa = e
                    .base
                    .checked_add(u64::from(bdf & 0xffff) << 12)
                    .ok_or("ECAM overflow")?;
                x.config = Region {
                    pa,
                    va: 0,
                    bytes: 4096,
                };
            }
            self.msix[slot] = irq;
        }
        for other in self.devices.iter().flatten() {
            if other.bdf == bdf
                || other.regions.iter().any(|a| {
                    a.bytes != 0
                        && d.regions
                            .iter()
                            .any(|b| b.bytes != 0 && a.pa < b.pa + b.bytes && b.pa < a.pa + a.bytes)
                })
            {
                return Err("conflicting VirtIO PCI functions");
            }
        }
        self.devices[slot] = Some(d);
        self.targets[slot] = Some((handle, u16::from_le_bytes([config[4], config[5]])));
        Ok(())
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "loongarch64"))]
    fn resolve(
        &mut self,
        tables: &Tables,
        isa: Isa,
        bsp: u64,
        optional: bool,
    ) -> Result<BlockChoice> {
        let missing = tables.ecam.is_empty();
        if self.probe[0] && !optional && (missing || self.msix[0].is_none()) {
            return Err("requested block MSI-X unavailable");
        }
        if self.probe[2] && self.devices[2].is_some() && (missing || self.msix[2].is_none()) {
            return Err("requested RNG MSI-X unavailable");
        }
        if !optional {
            return Ok(BlockChoice::default());
        }
        let reason = if self.allowed & 1 == 0 {
            "no-grant"
        } else if self.devices[0].is_none() {
            "no-device"
        } else if tables.remapping {
            "remapping"
        } else if missing {
            "no-ecam"
        } else if !tables.qemu {
            "board"
        } else if isa == Isa::X86_64 && tables.pm1a_port != glenda_boot_options::hardware::Q35_PM1A
        {
            "not-q35"
        } else if isa == Isa::X86_64 && tables.cpus.iter().any(|&id| id >= 255) {
            "apic-id"
        } else if isa == Isa::Loongarch64 && tables.pch.is_none() {
            "no-pch"
        } else if isa == Isa::Loongarch64 && bsp >= 4 {
            "boot-cpuid"
        } else if self.devices[0].is_some_and(|d| d.bdf > 255) {
            "pci-domain"
        } else if self.msix[0].is_none() {
            "no-vectors"
        } else {
            return Ok(BlockChoice {
                reason: Some("available"),
                omitted: None,
            });
        };
        Ok(BlockChoice {
            reason: Some(reason),
            omitted: self.msix[0].take(),
        })
    }

    pub(crate) fn devices(&self) -> Devices {
        self.devices
    }

    pub(crate) fn enable(
        &self,
        expected: &Devices,
        mut write: impl FnMut(T, u16) -> Result<()>,
    ) -> Result<()> {
        let mut selected = *expected;
        for (i, d) in selected.iter_mut().enumerate() {
            if let Some(d) = d {
                if d.id != IDS[i] || d.transport != PCI {
                    return Err("invalid selected PCI device");
                }
                // Loader mapping has assigned virtual addresses since discovery.
                for region in &mut d.regions {
                    region.va = 0;
                }
            }
        }
        if self.devices != selected {
            return Err("PCI configuration changed before activation");
        }
        for (i, target) in self.targets.iter().enumerate() {
            let Some((io, original)) = *target else {
                continue;
            };
            // Runtime MSI-X activation is separate. Suppress legacy INTx.
            let command = original | 0x406;
            if original != command && write(io, command).is_err() {
                // A failed write may have reached the device. Restore this
                // command too, then unwind all preceding changes in reverse.
                let mut failed = false;
                for &(other, old) in self.targets[..=i].iter().rev().flatten() {
                    if old | 0x406 != old && write(other, old).is_err() {
                        failed = true
                    }
                }
                return Err(if failed {
                    "PCI activation rollback failed"
                } else {
                    "PCI command rejected"
                });
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Function(*mut pci::Protocol);
impl Function {
    fn descriptor(self, services: &efi::BootServices, index: u8) -> Result<[u8; 46]> {
        let mut raw = ptr::null_mut();
        // SAFETY: The protocol was opened on this boot CPU. Firmware returns
        // an allocated resource list. Read its QWord body only after the tag,
        // descriptor length and resource type match. Free it on either path.
        unsafe {
            if ((*self.0).get_bar_attributes)(self.0, index, ptr::null_mut(), &mut raw).is_error()
                || raw.is_null()
            {
                return Err("VirtIO BAR attributes unavailable");
            }
            let result = if raw.cast::<u8>().read() == 0x8a
                && raw.cast::<[u8; 3]>().read() == [0x8a, 43, 0]
                && raw.cast::<[u8; 4]>().read() == [0x8a, 43, 0, 0]
            {
                Ok(raw.cast::<[u8; 46]>().read())
            } else {
                Err("invalid VirtIO BAR descriptor")
            };
            if (services.free_pool)(raw).is_error() {
                return Err("cannot release BAR descriptor");
            }
            result
        }
    }
    fn command(self, mut value: u16) -> Result<()> {
        // SAFETY: A live protocol, one aligned command register, local
        // two-byte buffers. Do not write PCI status (write-one-to-clear).
        unsafe {
            let mut check = 0u16;
            let access = &(*self.0).pci;
            if (access.write)(
                self.0,
                pci::WIDTH_UINT16,
                4,
                1,
                ptr::from_mut(&mut value).cast(),
            )
            .is_error()
                || (access.read)(
                    self.0,
                    pci::WIDTH_UINT16,
                    4,
                    1,
                    ptr::from_mut(&mut check).cast(),
                )
                .is_error()
                || check != value
            {
                return Err("PCI command verification failed");
            }
        }
        Ok(())
    }
}

/// LocateDevicePath returns the longest PCI I/O prefix for the image's
/// filesystem (partition or whole disk). A USB, IDE or NVMe controller
/// will not match a VirtIO block function. Non-PCI paths have no prefix.
fn boot_controller(
    services: &efi::BootServices,
    image: efi::Handle,
) -> Result<Option<efi::Handle>> {
    let mut raw = ptr::null_mut();
    let mut loaded = loaded_image::PROTOCOL_GUID;
    let mut path_guid = device_path::PROTOCOL_GUID;
    let mut pci_guid = pci::PROTOCOL_GUID;
    // SAFETY: Protocols belong to live handles during boot. Firmware may
    // advance the local path cursor, but the path buffer remains borrowed.
    unsafe {
        if (services.handle_protocol)(image, &mut loaded, &mut raw).is_error() || raw.is_null() {
            return Err("cannot resolve loaded image");
        }
        let device = (*raw.cast::<loaded_image::Protocol>()).device_handle;
        raw = ptr::null_mut();
        if device.is_null()
            || (services.handle_protocol)(device, &mut path_guid, &mut raw).is_error()
            || raw.is_null()
        {
            return Err("missing boot device path");
        }
        let mut path = raw.cast::<device_path::Protocol>();
        let mut controller = ptr::null_mut();
        let status = (services.locate_device_path)(&mut pci_guid, &mut path, &mut controller);
        if status == efi::Status::NOT_FOUND {
            return Ok(None);
        }
        if status.is_error() || controller.is_null() {
            return Err("cannot resolve boot controller");
        }
        Ok(Some(controller))
    }
}

pub(crate) fn eligible<T: Eq>(allowed: u8, id: [u8; 4], handle: T, boot: Option<T>) -> bool {
    virtio_slot(id)
        .is_some_and(|slot| allowed & (1 << slot) != 0 && (slot != 0 || boot != Some(handle)))
}

fn scan(
    services: &efi::BootServices,
    ecam: &[Ecam],
    allowed: u8,
    image: efi::Handle,
) -> Result<Plan<Function>> {
    let mut plan = Plan::for_firmware(allowed)?;
    if allowed == 0 {
        return Ok(plan);
    }
    let mut guid = pci::PROTOCOL_GUID;
    let mut count = 0;
    let mut list = ptr::null_mut();
    // SAFETY: Live EFI Boot Services. The handle list is owned by the
    // caller and released below, including on any protocol/parse failure.
    unsafe {
        let status = (services.locate_handle_buffer)(
            efi::BY_PROTOCOL,
            &mut guid,
            ptr::null_mut(),
            &mut count,
            &mut list,
        );
        if status == efi::Status::NOT_FOUND {
            return Ok(plan);
        }
        if status.is_error() || list.is_null() {
            return Err("PCI discovery failed");
        }
        let result = (|| {
            if count > 4096 {
                return Err("PCI handle limit");
            }
            let boot = if allowed & 1 != 0 {
                boot_controller(services, image)?
            } else {
                None
            };
            for &handle in slice::from_raw_parts(list, count) {
                let mut raw = ptr::null_mut();
                if (services.handle_protocol)(handle, &mut guid, &mut raw).is_error()
                    || raw.is_null()
                {
                    return Err("PCI I/O protocol unavailable");
                }
                let io = raw.cast::<pci::Protocol>();
                let mut config = [0u8; 256];
                if ((*io).pci.read)(io, pci::WIDTH_UINT8, 0, 4, config.as_mut_ptr().cast())
                    .is_error()
                {
                    return Err("cannot read PCI identity");
                }
                let identity = config[..4].try_into().unwrap();
                if !eligible(allowed, identity, handle, boot) {
                    continue;
                }
                let (mut seg, mut bus, mut dev, mut fun) = (0, 0, 0, 0);
                if ((*io).get_location)(io, &mut seg, &mut bus, &mut dev, &mut fun).is_error()
                    || ((*io).pci.read)(
                        io,
                        pci::WIDTH_UINT8,
                        0,
                        config.len(),
                        config.as_mut_ptr().cast(),
                    )
                    .is_error()
                    || config[..4] != identity
                {
                    return Err("invalid PCI function");
                }
                let f = Function(io);
                plan.consider(f, &config, [seg, bus, dev, fun], ecam, |i| {
                    f.descriptor(services, i)
                })?;
            }
            Ok(plan)
        })();
        if (services.free_pool)(list.cast()).is_error() {
            return Err("cannot release PCI handles");
        }
        result
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "loongarch64")))]
pub fn discover(
    services: &efi::BootServices,
    ecam: &[Ecam],
    required: u8,
    image: efi::Handle,
) -> Result<Devices> {
    Ok(scan(services, ecam, required, image)?.devices())
}

#[cfg(any(target_arch = "x86_64", target_arch = "loongarch64"))]
pub fn discover_pc(
    services: &efi::BootServices,
    tables: &Tables,
    required: u8,
    image: efi::Handle,
    isa: Isa,
    bsp: u64,
) -> Result<(Devices, [Option<Msix>; 3], BlockChoice)> {
    let mut plan = scan(services, &tables.ecam, required, image)?;
    let choice = plan.resolve(
        tables,
        isa,
        bsp,
        block_policy(required) == BlockPolicy::Prefer,
    )?;
    Ok((plan.devices(), plan.msix, choice))
}

pub fn activate(
    services: &efi::BootServices,
    hardware: &Inventory,
    image: efi::Handle,
    choice: &BlockChoice,
) -> Result<()> {
    let selected = hardware.devices.map(|d| d.filter(|x| x.transport == PCI));
    let mut mask = 0;
    for (i, device) in selected.iter().enumerate() {
        if device.is_some() {
            mask |= 1 << i
        }
    }
    // Exact BDF equality binds activation to the already validated ECAM.
    let plan = scan(services, &[], mask, image)?;
    plan.recheck(hardware, choice)?;
    plan.enable(&selected, Function::command)
}

impl<T: Copy> Plan<T> {
    fn recheck(&self, hardware: &Inventory, choice: &BlockChoice) -> Result<()> {
        if choice.omitted.is_some() && hardware.block_msix.is_some() {
            return Err("unexpected block MSI-X grant");
        }
        let mut expected = [
            hardware.block_msix.or(choice.omitted),
            None,
            hardware.rng_msix,
        ];
        for x in expected.iter_mut().flatten() {
            x.config = Region::default();
            x.table.va = 0;
            x.pending.va = 0;
        }
        if self.msix != expected {
            return Err("MSI-X changed before activation");
        }
        Ok(())
    }
}

// The host PCI fixture includes this module directly.
#[cfg(all(test, any(target_arch = "x86_64", target_arch = "loongarch64")))]
mod preference {
    use super::*;
    use glenda_boot_options::hardware::{Pch, Q35_PM1A};
    use glenda_loader::acpi::Source;

    fn tables() -> Tables {
        Tables {
            cpus: [0, 1].into_iter().collect(),
            local_apic: None,
            console: Default::default(),
            source: Source::Q35,
            pm1a_port: Q35_PM1A,
            pm1a: None,
            sleep: Region::default(),
            ecam: [Ecam {
                base: 0xb0000000,
                segment: 0,
                first: 0,
                last: 255,
            }]
            .into_iter()
            .collect(),
            qemu: true,
            pch: Some(Pch {
                address: 0x31000000,
                first: 96,
                count: 80,
                cascade: 4,
            }),
            remapping: false,
        }
    }
    fn plan() -> Plan<u8> {
        let mut p = Plan::new(5).unwrap();
        for slot in [0, 2] {
            p.probe[slot] = true;
            p.devices[slot] = Some(Device {
                id: IDS[slot],
                bdf: slot as u32,
                transport: PCI,
                ..Default::default()
            });
            p.msix[slot] = Some(Msix {
                bdf: slot as u32,
                offset: 144,
                ..Default::default()
            });
        }
        p
    }

    #[test]
    fn installed_driver_mask_and_boot_only_media() {
        let configured = option_env!("GLENDA_BLK_MSIX");
        for allowed in 0..=7 {
            let mut p = Plan::<u8>::for_firmware(allowed).unwrap();
            let requested = allowed & 1 != 0;
            assert_eq!(
                p.probe[0],
                match configured {
                    Some("0") => false,
                    None => requested,
                    _ => true,
                }
            );
            assert_eq!(
                p.probe[2],
                cfg!(target_arch = "x86_64") && option_env!("GLENDA_RNG_MSIX") == Some("1")
            );
            // The only disk is the EFI boot controller, not a data disk.
            assert!(!eligible(allowed, [0xf4, 0x1a, 0x42, 0x10], 1, Some(1)));
            let optional = block_policy(allowed) == BlockPolicy::Prefer;
            let result = p.resolve(&tables(), Isa::X86_64, 0, optional);
            if configured == Some("1") {
                assert!(matches!(result, Err("requested block MSI-X unavailable")));
            } else {
                let reason = match (configured, requested) {
                    (Some("0"), _) | (None, false) => None,
                    (_, true) => Some("no-device"),
                    (_, false) => Some("no-grant"),
                };
                assert_eq!(result.unwrap().reason, reason);
            }
            assert_eq!(p.msix, [None; 3]);
            p.enable(&[None; 3], |_, _| panic!("boot disk activation"))
                .unwrap();
        }
    }

    #[test]
    fn block_is_optional_rng_is_independent() {
        let mut t = tables();
        for isa in [Isa::X86_64, Isa::Loongarch64] {
            let mut p = plan();
            let grants = p.msix;
            assert_eq!(
                p.resolve(&t, isa, 0, true).unwrap().reason,
                Some("available")
            );
            assert_eq!(p.msix, grants);
            p.msix[0] = None;
            assert!(matches!(
                p.resolve(&t, isa, 0, false),
                Err("requested block MSI-X unavailable")
            ));
            assert_eq!(
                p.resolve(&t, isa, 0, true).unwrap().reason,
                Some("no-vectors")
            );
            assert_eq!(p.msix[2], grants[2]);
            p.msix[2] = None;
            assert!(matches!(
                p.resolve(&t, isa, 0, true),
                Err("requested RNG MSI-X unavailable")
            ));
        }
        let mut p = Plan::<u8>::new(0).unwrap();
        assert_eq!(p.resolve(&t, Isa::X86_64, 0, false).unwrap().reason, None);
        assert_eq!(
            p.resolve(&t, Isa::X86_64, 0, true).unwrap().reason,
            Some("no-grant")
        );
        t.pch = None;
        assert_eq!(
            plan()
                .resolve(&t, Isa::Loongarch64, 0, true)
                .unwrap()
                .reason,
            Some("no-pch")
        );
        t.ecam.clear();
        let mut p = plan();
        p.probe[2] = false;
        p.msix[2] = None;
        assert_eq!(
            p.resolve(&t, Isa::X86_64, 0, true).unwrap().reason,
            Some("no-ecam")
        );
    }

    #[test]
    fn omitted_capability_still_requires_exact_recheck() {
        let mut t = tables();
        t.remapping = true;
        let mut initial = plan();
        let choice = initial.resolve(&t, Isa::X86_64, 0, true).unwrap();
        assert_eq!(choice.reason, Some("remapping"));
        assert_eq!(initial.msix[0], None);
        let mut hw = Inventory {
            rng_msix: initial.msix[2],
            ..Default::default()
        };
        let mut final_read = plan();
        final_read.recheck(&hw, &choice).unwrap();
        final_read.msix[0].as_mut().unwrap().table_word += 8;
        assert!(final_read.recheck(&hw, &choice).is_err());
        final_read.msix[0] = None;
        assert!(final_read.recheck(&hw, &choice).is_err());
        hw.block_msix = choice.omitted;
        assert!(plan().recheck(&hw, &choice).is_err());
    }

    #[test]
    fn physical_targets_and_domain_limits() {
        let mut t = tables();
        t.cpus.push(255);
        assert_eq!(
            plan().resolve(&t, Isa::X86_64, 0, true).unwrap().reason,
            Some("apic-id")
        );
        assert_eq!(
            plan()
                .resolve(&t, Isa::Loongarch64, 4, true)
                .unwrap()
                .reason,
            Some("boot-cpuid")
        );
        assert_eq!(
            plan()
                .resolve(&t, Isa::Loongarch64, 0, true)
                .unwrap()
                .reason,
            Some("available")
        );
        let mut p = plan();
        p.devices[0].as_mut().unwrap().bdf = 256;
        assert_eq!(
            p.resolve(&t, Isa::Loongarch64, 0, true).unwrap().reason,
            Some("pci-domain")
        );
    }
}
