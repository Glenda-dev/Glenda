//! Explicit native profile only. Firmware owns PCI resources until exit.
//! Read BAR lengths through EFI_PCI_IO_PROTOCOL, never by writing size masks.
use super::{Result,efi,ptr,slice};
#[cfg(target_arch="loongarch64")]
use glenda_loader::la_efi as r_efi;
use glenda_loader::memory::Record;
use glenda_module::assembly::fabric::Profile;
use r_efi::protocols::pci_io as pci;

pub(crate) fn discover(services:&efi::BootServices,record:&mut Record<'_>,p:Profile)->Result<()> {
    let mut guid=pci::PROTOCOL_GUID;
    let mut count=0;
    let mut list=ptr::null_mut();
    // SAFETY: The boot CPU owns the UEFI handle database until exit.
    unsafe{
        if (services.locate_handle_buffer)(efi::BY_PROTOCOL,&mut guid,ptr::null_mut(),&mut count,&mut list).is_error() || list.is_null() || count>4096{
            return Err("missing fabric PCI database");
        }
        let result=(||{
            let mut seen=0;
            for &handle in slice::from_raw_parts(list,count){
                let mut iface=ptr::null_mut();
                if (services.handle_protocol)(handle,&mut guid,&mut iface).is_error() || iface.is_null(){return Err("PCI protocol");}
                let io=iface.cast::<pci::Protocol>();
                let mut config=[0u8;64];
                if ((*io).pci.read)(io,pci::WIDTH_UINT8,0,config.len(),config.as_mut_ptr().cast()).is_error(){return Err("fabric PCI read");}
                if config[..4]!=[0xf4,0x1a,0x10,0x11]{continue;}
                let (mut seg,mut bus,mut slot,mut fun)=(0,0,0,0);
                if ((*io).get_location)(io,&mut seg,&mut bus,&mut slot,&mut fun).is_error() || (seg,bus,fun)!=(0,0,0){return Err("fabric BDF");}
                let d=match slot{
                    8=>p.nic,
                    9=>p.app.ok_or("node C has app BAR")?,
                    _=>return Err("unapproved ivshmem device"),
                };
                if seen&(1<<slot)!=0{return Err("duplicate ivshmem slot");}
                seen|=1<<slot;
                let mut raw=ptr::null_mut();
                if ((*io).get_bar_attributes)(io,2,ptr::null_mut(),&mut raw).is_error() || raw.is_null(){return Err("BAR2 unavailable");}
                // The QWord descriptor starts with tag, 16-bit size and
                // resource type. Only access its body after checking those.
                if slice::from_raw_parts(raw.cast::<u8>(),4)!=[0x8a,43,0,0]{
                    (services.free_pool)(raw);
                    return Err("BAR2 descriptor");
                }
                let desc=raw.cast::<[u8;46]>().read();
                (services.free_pool)(raw);
                let pa=glenda_loader::memory::ivshmem(&config,&desc,d.bytes)?;
                // Memory decode only. No bus mastering, interrupt or DMA.
                let mut command=(u16::from_le_bytes([config[4],config[5]])&!5)|0x402;
                if ((*io).pci.write)(io,pci::WIDTH_UINT16,4,1,ptr::from_mut(&mut command).cast()).is_error(){return Err("BAR2 decode");}
                record.defer(pa,d)?;
            }
            if seen!=if p.app.is_some(){0x300}else{0x100}{return Err("fabric PCI inventory");}
            Ok(())
        })();
        (services.free_pool)(list.cast());
        result
    }
}
