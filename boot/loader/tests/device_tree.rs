//! Build small fixtures with the reference device tree compiler. No firmware,
//! target tools or physical address dereferences are involved.
use glenda_boot_options::hardware::{GOLDFISH, MMIO, PL011, UART_16550};
use glenda_loader::platform::{Isa, Platform, utc};
use std::{
    io::Write,
    process::{Command, Stdio},
};

const ARM: &str = r#"/dts-v1/;
/ {
    #address-cells = <2>; #size-cells = <2>;
    interrupt-parent = <&irq>;
    chosen { stdout-path = "debug:115200n8"; };
    aliases { debug = &port; };
    cpus {
        #address-cells = <1>; #size-cells = <0>;
        cpu@3 { device_type = "cpu"; reg = <3>; };
        cpu@5 { device_type = "cpu"; reg = <5>; status = "disabled"; };
        cpu@7 { device_type = "cpu"; reg = <7>; };
    };
    uart@1000 { compatible = "arm,pl011"; reg = <0 0x1000 0 0x1000>; };
    unused {
        status = "disabled";
        ghost@0 { compatible = "virtio,mmio"; };
        ghost-intc { compatible = "arm,gic-v3"; };
    };
    bus@100000000 {
        #address-cells = <1>; #size-cells = <1>;
        ranges = <0 1 0 0x10000000>;
        irq: interrupt-controller@200000 {
            compatible = "arm,gic-v3"; interrupt-controller;
            #interrupt-cells = <3>;
            reg = <0x200000 0x10000 0x300000 0x80000>;
        };
        io@5000 {
            #address-cells = <1>; #size-cells = <1>;
            ranges = <0 0x5000 0x4000>; dma-coherent;
            port: uart@40 {
                compatible = "ns16550a"; reg = <0x40 0x100>;
                reg-shift = <2>; reg-io-width = <4>; reg-offset = <4>;
            };
            rtc@800 { compatible = "google,goldfish-rtc"; reg = <0x800 8>; };
            block@1000 { compatible = "virtio,mmio"; reg = <0x1000 0x200>; interrupts = <0 13 1>; };
            unused@1200 { compatible = "virtio,mmio"; reg = <0x1200 0x200>; interrupts = <0 15 1>; };
            net@2000 { compatible = "virtio,mmio"; reg = <0x2000 0x200>; interrupts = <0 42 1>; };
            off@2200 { compatible = "virtio,mmio"; reg = <0x2200 0x200>; status = "disabled"; };
        };
    };
};"#;

fn compile(src: &str) -> Vec<u8> {
    let mut child = Command::new("dtc")
        .args(["-q", "-I", "dts", "-O", "dtb", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("install dtc (device-tree-compiler)");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(src.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    output.stdout
}
fn arm(
    dtb: &[u8],
    mask: u8,
    probe: impl FnMut(u64) -> glenda_loader::Result<[u32; 3]>,
) -> glenda_loader::Result<Platform> {
    Platform::discover(Isa::Arm64, 7, dtb, 24_000_000, 48, 9, mask, probe)
}
fn absent(_: u64) -> glenda_loader::Result<[u32; 3]> {
    Ok([0; 3])
}
#[test]
fn translated_buses_and_inherited_interrupts() {
    let mut addresses = Vec::new();
    let p = arm(&compile(ARM), 3, |pa| {
        addresses.push(pa);
        Ok([
            0x74726976,
            2,
            match pa {
                0x1_0000_6000 => 2,
                0x1_0000_6200 => 0,
                0x1_0000_7000 => 1,
                _ => panic!("unexpected probe {pa:#x}"),
            },
        ])
    })
    .unwrap();
    assert_eq!(&*p.cpus, &[7, 3]);
    assert_eq!(addresses, [0x1_0000_6000, 0x1_0000_6200, 0x1_0000_7000]);
    let c = p.hardware.console;
    assert_eq!(
        (c.kind, c.width, c.shift, c.address),
        (UART_16550, 4, 2, 0x1_0000_5044)
    );
    assert_eq!(
        (p.hardware.rtc_kind, p.hardware.rtc.pa),
        (GOLDFISH, 0x1_0000_5800)
    );
    let gic = p.gic.unwrap();
    assert_eq!(gic.distributor, 0x1_0020_0000);
    assert_eq!(&*gic.redistributors, &[(0x1_0030_0000, 0x40000)]);
    let [Some(blk), Some(net), None] = p.hardware.devices else {
        panic!()
    };
    assert_eq!((blk.id, blk.transport, blk.irq), (2, MMIO, 45));
    assert_eq!((net.id, net.transport, net.irq), (1, MMIO, 74));
}

#[test]
fn explicitly_disabled_and_unselected_devices() {
    let src = ARM
        .replace("debug:115200n8", "/uart@1000")
        .replace("google,goldfish-rtc", "unrelated,rtc");
    let p = arm(&compile(&src), 0, |_| panic!("unapproved device probe")).unwrap();
    assert_eq!(
        (p.hardware.console.kind, p.hardware.console.address),
        (PL011, 0x1000)
    );
    assert_eq!(p.hardware.rtc_kind, 0);
    assert_eq!(p.hardware.devices, [None; 3]);
    let dtb = compile(ARM);
    assert!(arm(&dtb, 3, |_| Ok([0x74726976, 2, 1])).is_err());
    assert!(arm(&dtb, 3, |_| Ok([0x74726976, 1, 1])).is_err());
    assert!(arm(&dtb, 3, |_| Ok([0, 2, 1])).is_err());
    assert!(
        arm(&dtb, 1, |_| Ok([0, 1, 1]))
            .unwrap()
            .hardware
            .devices
            .iter()
            .all(Option::is_none)
    );
}

#[test]
fn reject_inconsistent_buses_before_access() {
    for (from, to) in [
        ("ranges = <0 0x5000 0x4000>;", ""),
        ("0x5000 0x4000", "0x5000 0x20"),
        ("0x5000 0x4000", "0x5000 0x4000 0 0x7000 0x4000"),
        ("0x2000 0x200", "0x1100 0x200"),
        ("dma-coherent;", "dma-coherent; iommus = <4>;"),
        ("dma-coherent;", "dma-coherent; dma-ranges = <0 0 0x4000>;"),
        ("dma-coherent;", ""),
        ("interrupt-parent = <&irq>", "interrupt-parent = <0x0777>"),
        ("interrupts = <0 42 1>", "interrupts = <0 13 1>"),
        ("reg-io-width = <4>", "reg-io-width = <2>"),
        ("reg-offset = <4>", "reg-offset = <248>"),
        ("debug:115200n8", "missing:115200"),
        ("0x300000 0x80000", "0x300000 0x20000"),
        ("0x300000 0x80000", "0x300001 0x80000"),
    ] {
        let src = ARM.replace(from, to);
        assert_ne!(src, ARM);
        assert!(
            arm(&compile(&src), 3, |_| panic!("touched hardware for {to}")).is_err(),
            "accepted {from} -> {to}"
        );
    }
}

#[test]
fn supervisor_context_uses_interrupts_extended_index() {
    let rv = r#"/dts-v1/;
/ {
    #address-cells=<1>; #size-cells=<1>;
    cpus {
        #address-cells=<1>; #size-cells=<0>; timebase-frequency=<24000000>;
        cpu@11 {
            device_type="cpu"; reg=<17>;
            cpu_irq: interrupt-controller { compatible="riscv,cpu-intc"; interrupt-controller; #interrupt-cells=<1>; };
        };
    };
    bus@70000000 {
        #address-cells=<1>; #size-cells=<1>; ranges=<0 0x70000000 0x800000>;
        interrupt-parent=<&intc>;
        uart@10 { compatible="ns16550a"; reg=<16 8>; };
        intc: interrupt-controller@100000 {
            compatible="sifive,plic-1.0.0","riscv,plic0"; interrupt-controller;
            #interrupt-cells=<1>; riscv,ndev=<1023>; reg=<0x100000 0x400000>;
            interrupts-extended=<&cpu_irq 11 &cpu_irq 9>;
        };
        virtio@3000 {compatible="virtio,mmio"; reg=<0x3000 0x1000>;interrupts=<1023>;};
    };
};"#;
    let parse = |s: &str| {
        Platform::discover(Isa::Riscv64, 17, &compile(s), 0, 39, 19, 4, |_| {
            Ok([0x74726976, 2, 4])
        })
    };
    let p = parse(rv).unwrap();
    // The order of CPUs in the DT need not match the logical CPU list or
    // the order of their interrupt contexts. Cause 11 is machine-only.
    let multi = rv.replace("cpu@11 {", r#"
        cpu@2b {
            device_type="cpu"; reg=<43>;
            other: interrupt-controller { compatible="riscv,cpu-intc"; interrupt-controller; #interrupt-cells=<1>; };
        };
        cpu@11 {"#).replace("&cpu_irq 11 &cpu_irq 9", "&other 11 &cpu_irq 11 &other 9 &cpu_irq 9");
    let topology = parse(&multi).unwrap();
    assert_eq!(&topology.cpus[..], &[17, 43]);
    let map = topology.hardware;
    assert_eq!(&map.contexts.0[..2], &[4, 3]);
    let extra = map.controller(1, 43).unwrap();
    assert_eq!((extra.enable.pa, extra.context.pa), (0x70102100, 0x70302000));
    assert_eq!(map.extra_context_pages().count(), 1);
    assert!(map.controller(2, 43).is_none());
    assert!(parse(&multi.replace("&other 11", "&other 9")).is_err());
    let missing = parse(&multi.replace("&other 9", "&other 0xffffffff")).unwrap();
    assert!(missing.hardware.controller(1, 43).is_none());
    assert_eq!(missing.hardware.extra_context_pages().count(), 0);
    assert_eq!(p.clock_hz, 24_000_000);
    let irq = p.hardware.plic.unwrap();
    assert_eq!(
        (irq.hart, irq.enable.pa, irq.context.pa),
        (17, 0x70102080, 0x70301000)
    );
    assert!(parse(&rv.replace("&cpu_irq 11", "&cpu_irq 9")).is_err());
    assert!(parse(&rv.replace("interrupts=<1023>", "interrupts=<1024>")).is_err());
    assert!(parse(&rv.replace("0x100000 0x400000", "0x100000 0x200000")).is_err());
}
#[test]
fn checked_efi_calendar() {
    assert_eq!(utc(1970, 1, 1, 0, 0, 0, 0), Some(0));
    assert_eq!(utc(2000, 2, 29, 0, 0, 0, 9), Some(951782400_000000009));
    assert!(utc(2100, 2, 29, 0, 0, 0, 0).is_none());
    assert!(utc(2026, 1, 1, 23, 59, 60, 0).is_none());
    assert!(utc(2026, 1, 1, 0, 0, 0, 1_000_000_000).is_none());
    assert!(utc(2554, 12, 31, 0, 0, 0, 0).is_none());
    assert!(arm(&compile(ARM), 0, absent).is_ok());
}

const HOST: &str = r##"pci@800000 {
    compatible = "pci-host-ecam-generic";
    #address-cells = <3>; #size-cells = <2>; dma-coherent;
    linux,pci-domain = <36>; bus-range = <5 8>;
    reg = <0x800000 0x400000>;
    ranges = <0x02000000 0 0x400000 0x2000000 0 0x100000>;
};"##;

fn pci_fixture(
    host: &str,
    mask: u8,
    kind: u32,
    bdf: u32,
    pa: u64,
) -> glenda_loader::Result<Platform> {
    use glenda_boot_options::hardware::{Device, PCI};
    let dtb = compile(&ARM.replace("irq: interrupt", &format!("{host} irq: interrupt")));
    Platform::discover_with_pci(
        Isa::Arm64,
        7,
        &dtb,
        24_000_000,
        48,
        9,
        mask,
        |addr| Ok([0x74726976, 2, if addr == 0x1_0000_6000 { kind } else { 0 }]),
        |hosts| {
            assert_eq!(hosts.len(), 1);
            let h = &hosts[0];
            assert_eq!(
                (h.base, h.segment, h.first, h.last),
                (0x1_0030_0000, 36, 5, 8)
            );
            let mut device = Device {
                id: 2,
                transport: PCI,
                bdf,
                multiplier: 4,
                ..Default::default()
            };
            for (i, r) in device.regions.iter_mut().enumerate() {
                r.pa = pa + i as u64 * 4096;
                r.bytes = 4096;
            }
            Ok([Some(device), None, None])
        },
    )
}

#[test]
fn translated_ecam_and_pci_memory_windows() {
    const BDF: u32 = 36 << 16 | 6 << 8 | 24;
    const BAR: u64 = 0x1_0200_0000;
    let p = pci_fixture(HOST, 3, 1, BDF, BAR).unwrap();
    assert_eq!(p.hardware.devices[0].unwrap().bdf, BDF);
    assert_eq!(p.hardware.devices[1].unwrap().transport, MMIO);
    for (mask, kind, bdf, pa, reason) in [
        (3, 2, BDF, BAR, "ambiguous VirtIO MMIO and PCI device"),
        (2, 0, BDF, BAR, "unauthorized PCI device"),
        (1, 0, BDF + 0x10000, BAR, "PCI device outside DT ECAM"),
        (1, 0, BDF + 0x300, BAR, "PCI device outside DT ECAM"),
        (
            1,
            0,
            BDF,
            BAR + 0xfd000,
            "PCI region outside usable DT ranges",
        ),
    ] {
        assert_eq!(pci_fixture(HOST, mask, kind, bdf, pa).err(), Some(reason));
    }
    for host in [
        HOST.replace("<5 8>", "<5 9>"),
        HOST.replace("<5 8>", "<8 5>"),
        HOST.replace("dma-coherent;", ""),
        HOST.replace("dma-coherent;", "dma-coherent; iommu-map = <0 1 2 3>;"),
        HOST.replace("<36>", "<65536>"),
        HOST.replace("0 0x100000>", "0>"),
        format!("{}{}", HOST, HOST.replace("@800000", "@900000")),
    ] {
        assert!(pci_fixture(&host, 1, 0, BDF, BAR).is_err());
    }
    // Missing or disabled host and zero authority must not invoke EFI.
    for (host, mask) in [
        (String::new(), 1),
        (HOST.replace("dma-coherent;", r#"status = "disabled";"#), 1),
        (HOST.to_string(), 0),
    ] {
        let p = pci_fixture(&host, mask, 0, BDF, BAR).unwrap();
        assert_eq!(p.hardware.devices, [None; 3]);
    }
}
