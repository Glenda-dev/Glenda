from pathlib import Path
import shutil


def inject(src):
    here = Path(__file__).resolve().parent
    loader = src / 'boot/loader/src'
    kernel = src / 'kernel/arch/src'

    def replace(file, old, new):
        text = file.read_text()
        if text.count(old) != 1:
            raise RuntimeError(f'changed test hook {file} {old}')
        file.write_text(text.replace(old, new))

    shutil.copyfile(here / 'dmar.rs', loader / 'dmar.rs')
    shutil.copyfile(here / 'bridge.rs', kernel / 'bridge.rs')
    shutil.copyfile(here / 'probe.rs', kernel / 'vtd.rs')
    replace(loader / 'lib.rs', 'pub mod acpi;', 'pub mod acpi; pub mod dmar;')
    replace(loader / 'amd64.rs', 'fn resource(', 'pub(crate) fn resource(')
    replace(loader / 'acpi.rs', 'b"APIC" => 0,',
            'b"DMAR" => { crate::dmar::dmar(b)?; continue; }, b"APIC" => 0,')
    replace(loader / 'uefi/pci.rs', 'if allowed == 0 {', 'if allowed == 0 && ecam.is_empty() {')
    replace(loader / 'uefi/pci.rs', 'if !eligible(allowed, identity, handle, boot) {',
            '''let edu = !ecam.is_empty() && identity==[0x34,0x12,0xe8,0x11];
                if !edu && !eligible(allowed, identity, handle, boot) {''')
    replace(loader / 'uefi/pci.rs', 'let f = Function(io);',
            '''let f = Function(io);
                if edu {
                    let bdf = location([seg,bus,dev,fun], ecam)?;
                    glenda_loader::dmar::edu(ecam,bdf,&config,&f.descriptor(services,0)?)?;
                    continue;
                }''')
    replace(loader / 'memory.rs', 'let uart = platform.hardware.console;', '''
        if let Some(pages) = crate::dmar::pages() {
            for (i,pa) in pages.into_iter().enumerate() {
                record.add(Region::new(pa, 0xffff_ffff_f110_0000+i as u64*PAGE, PAGE, MMIO, RW))?;
            }
        }
        let uart = platform.hardware.console;''')
    replace(kernel / 'lib.rs', 'mod platform;', 'mod platform; mod vtd;')
    replace(kernel / 'platform.rs', 'log(format_args!("GLENDA:ROOT"));',
            '''log(format_args!("GLENDA:ROOT"));
    if machine::MACHINE==62 {crate::vtd::run(&boot).unwrap_or_else(|e|fail(e)); machine::shutdown();}''')
