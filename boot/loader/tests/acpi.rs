use glenda_boot_options::hardware::{PORT_16550, UART_16550};
use glenda_loader::{
    acpi::{Source, Tables, parse, readable},
    platform::Isa,
};

fn sum(b: &mut [u8], idx: usize) {
    b[idx] = 0;
    b[idx] = b.iter().fold(0u8, |s, v| s.wrapping_sub(*v));
}
fn put(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes())
}
fn table(b: &mut [u8], base: usize, sig: &[u8; 4], n: usize) {
    let b = &mut b[base..base + n];
    b[..4].copy_from_slice(sig);
    put(b, 4, n as u32);
    b[10..16].copy_from_slice(b"BOCHS ");
    sum(b, 9)
}
fn fixture(la: bool) -> Vec<u8> {
    let mut b = vec![0; 0x7000];
    b[0x1000..0x1008].copy_from_slice(b"RSD PTR ");
    b[0x100f] = 2;
    put(&mut b, 0x1014, 36);
    put(&mut b, 0x1018, 0x2000);
    sum(&mut b[0x1000..0x1014], 8);
    sum(&mut b[0x1000..0x1024], 32);
    for i in 0..4 {
        put(&mut b, 0x2024 + i * 8, 0x3000 + i as u32 * 4096)
    }
    table(&mut b, 0x2000, b"XSDT", 68);
    if la {
        b[0x302c..0x302f].copy_from_slice(&[17, 15, 1]);
        put(&mut b, 0x3033, 7);
        put(&mut b, 0x3037, 1);
        // Keep this general-purpose firmware fixture valid even when the
        // EFI build explicitly requires an EIO PIC and a PCH MSI domain.
        let eio = 0x3000 + 59;
        b[eio..eio + 6].copy_from_slice(&[20, 13, 1, 4, 0, 1]);
        let msi = eio + 13;
        b[msi..msi + 3].copy_from_slice(&[21, 19, 1]);
        put(&mut b, msi + 3, 0x3100_0000);
        put(&mut b, msi + 11, 96);
        put(&mut b, msi + 15, 80);
        table(&mut b, 0x3000, b"APIC", 59 + 13 + 19)
    } else {
        put(&mut b, 0x3024, 0xfee00000);
        b[0x302c..0x3034].copy_from_slice(&[0, 8, 1, 2, 1, 0, 0, 0]);
        b[0x3034..0x3036].copy_from_slice(&[9, 16]);
        put(&mut b, 0x3038, 501);
        put(&mut b, 0x303c, 1);
        put(&mut b, 0x3040, 2);
        table(&mut b, 0x3000, b"APIC", 68)
    }
    put(&mut b, 0x402c, 0xb0000000);
    b[0x4037] = 255;
    table(&mut b, 0x4000, b"MCFG", 60);
    b[0x5028..0x502c].copy_from_slice(&[u8::from(!la), 8, 0, 1]);
    put(&mut b, 0x502c, if la { 0x1fe001e0 } else { 0x2f8 });
    table(&mut b, 0x5000, b"SPCR", 80);
    put(&mut b, 0x6040, 0x604);
    table(&mut b, 0x6000, b"FACP", 116);
    b
}
fn decode(b: &[u8], la: bool) -> Result<Tables, &'static str> {
    parse(
        0x1000,
        if la { Isa::Loongarch64 } else { Isa::X86_64 },
        48,
        |addr, n| {
            readable(addr, n, 48, [(9, 4096, 6)].into_iter())?;
            b.get(addr as usize..addr as usize + n)
                .ok_or("invalid slice")
        },
    )
    .map(|x| x.1)
}
#[test]
fn firmware_values() {
    let t = decode(&fixture(false), false).unwrap();
    assert_eq!(t.cpus.as_slice(), [2, 501]);
    assert_eq!(t.local_apic, Some(0xfee00000));
    assert_eq!(t.ecam[0].last, 255);
    assert_eq!(t.pm1a, Some((1, 0x604)));
    assert_eq!(t.console.address, 0x2f8);
    assert_eq!(t.console.kind, PORT_16550);
    assert_eq!(t.source, Source::Spcr);
    let t = decode(&fixture(true), true).unwrap();
    assert_eq!(t.cpus.as_slice(), [7]);
    assert_eq!(t.local_apic, None);
    assert_eq!(t.console.kind, UART_16550);
}
#[test]
fn checksums_and_lengths() {
    let b = fixture(false);
    for base in (0x1000..0x7000).step_by(4096) {
        let mut c = b.clone();
        c[base + 10] ^= 1;
        assert!(decode(&c, false).is_err());
        for n in [0, 35, 0xffff_ffff] {
            let mut c = b.clone();
            put(&mut c, base + 4, n);
            assert!(decode(&c, false).is_err());
        }
    }
    for n in 0..=255 {
        let mut c = b.clone();
        c[0x302d] = n;
        sum(&mut c[0x3000..0x3044], 9);
        assert_eq!(decode(&c, false).is_ok(), n == 8);
    }
}
#[test]
fn conflicts() {
    for (at, val, base, n) in [
        (0x3038, 2, 0x3000, 68),
        (0x3040, 1, 0x3000, 68),
        (0x202c, 0x3000, 0x2000, 68),
        (0x402c, 0, 0x4000, 60),
        (0x502c, 0xffff, 0x5000, 80),
    ] {
        let mut b = fixture(false);
        put(&mut b, at, val);
        sum(&mut b[base..base + n], 9);
        assert!(decode(&b, false).is_err())
    }
    let mut b = fixture(false);
    b.copy_within(0x402c..0x403c, 0x403c);
    table(&mut b, 0x4000, b"MCFG", 76);
    assert!(decode(&b, false).is_err())
}
#[test]
fn bounded_reads() {
    for (addr, n, kind) in [
        (4096, 4097, 9),
        (4096, 1, 7),
        (4096, 4, 11),
        (u64::MAX, 2, 9),
        (8192, 8, 10),
    ] {
        assert!(readable(addr, n, 48, [(kind, 4096, 1)].into_iter()).is_err())
    }
    assert!(readable(4096, 36, 48, [(9, 4096, 1), (10, 4096, 1)].into_iter()).is_err());
    assert!(readable(4096, 4096, 48, [(10, 4096, 1)].into_iter()).is_ok());
}
#[test]
fn debug_and_scoped_fallback() {
    let mut b = fixture(false);
    table(&mut b, 0x5000, b"SSDT", 80);
    assert_eq!(decode(&b, false).unwrap().source, Source::Q35);
    b[0x300a] = 0;
    sum(&mut b[0x3000..0x3044], 9);
    assert!(decode(&b, false).is_err());
    b[0x5024..0x5100].fill(0);
    put(&mut b, 0x5024, 44);
    put(&mut b, 0x5028, 1);
    let e = &mut b[0x502c..];
    e[1] = 38;
    e[3] = 1;
    e[13] = 0x80;
    e[18] = 22;
    e[20] = 34;
    e[22] = 1;
    e[23] = 8;
    put(e, 26, 0x3e8);
    put(e, 34, 8);
    table(&mut b, 0x5000, b"DBG2", 82);
    assert_eq!(decode(&b, false).unwrap().source, Source::Dbg2);
    b[0x502c + 18] = 0xff;
    sum(&mut b[0x5000..0x5052], 9);
    assert!(decode(&b, false).is_err())
}

#[test]
fn extended_control_and_processor_consistency() {
    use glenda_loader::acpi::match_processors;
    let mut b = fixture(false);
    b[0x6000 + 172..0x6000 + 176].copy_from_slice(&[1, 16, 0, 2]);
    put(&mut b, 0x6000 + 176, 0x604);
    table(&mut b, 0x6000, b"FACP", 244);
    let t = decode(&b, false).unwrap();
    assert_eq!(t.pm1a, Some((1, 0x604)));
    assert!(match_processors(&t.cpus, &[501, 2]).is_ok());
    assert!(match_processors(&t.cpus, &[501]).is_err());
    assert!(match_processors(&t.cpus, &[501, 501]).is_err());
    assert!(match_processors(&t.cpus, &[501, 1]).is_err());
    put(&mut b, 0x6000 + 176, 0x704);
    table(&mut b, 0x6000, b"FACP", 244);
    assert!(decode(&b, false).is_err());
}

fn profile(la: bool) -> Vec<u8> {
    let mut b = fixture(la);
    table(&mut b, 0x6800, b"DSDT", 48);
    put(&mut b, 0x6000 + 40, 0x6800);
    put(&mut b, 0x6000 + 140, 0x6800);
    if la {
        put(&mut b, 0x402c, 0x2000_0000);
        b[0x4037] = 127;
        put(&mut b, 0x6040, 0);
        b[0x6008] = 5;
        put(&mut b, 0x6000 + 112, 1 << 20);
        b[0x6000 + 245] = 8;
        b[0x6000 + 257] = 8;
        put(&mut b, 0x6000 + 248, 0x100e001c);
        put(&mut b, 0x6000 + 260, 0x100e001d);
        table(&mut b, 0x6000, b"FACP", 268)
    } else {
        b[0x6008] = 3;
        put(&mut b, 0x6000 + 56, 0x600);
        put(&mut b, 0x6000 + 76, 0x608);
        b[0x6000 + 88..0x6000 + 92].copy_from_slice(&[4, 2, 0, 4]);
        b[0x6000 + 172..0x6000 + 176].copy_from_slice(&[1, 16, 0, 0]);
        put(&mut b, 0x6000 + 176, 0x604);
        table(&mut b, 0x6000, b"FACP", 244)
    }
    for base in [0x3000, 0x4000, 0x6000, 0x6800] {
        b[base + 16..base + 24].copy_from_slice(b"BXPC    ");
        put(&mut b, base + 24, 1);
        b[base + 28..base + 32].copy_from_slice(b"BXPC");
        put(&mut b, base + 32, 1);
        fix(&mut b, base);
    }
    b
}
fn fix(b: &mut [u8], base: usize) {
    let n = u32::from_le_bytes(b[base + 4..base + 8].try_into().unwrap()) as usize;
    sum(&mut b[base..base + n], 9);
}
#[test]
fn only_matching_bxpc_board_and_control_gas_can_power_off() {
    for la in [false, true] {
        let b = profile(la);
        let t = decode(&b, la).unwrap();
        assert_eq!(t.pm1a_port, if la { 0 } else { 0x604 });
        assert_eq!(t.sleep.pa, if la { 0x100e001c } else { 0 });
        assert_eq!(t.sleep.bytes, u64::from(la));
        let denied = |b: &[u8]| {
            if let Ok(t) = decode(b, la) {
                assert_eq!(t.pm1a_port, 0);
                assert_eq!(t.sleep, Default::default());
            }
        };
        denied(&fixture(la));
        for base in [0x3000, 0x4000, 0x6000, 0x6800] {
            let mut c = b.clone();
            c[base + 20] ^= 1;
            fix(&mut c, base);
            denied(&c);
        }
        let mut c = b.clone();
        c[0x6824..0x6828].copy_from_slice(b"_S5_");
        denied(&c);
        let offsets: &[usize] = if la {
            &[8, 40, 114, 140, 244, 245, 246, 247, 248, 255, 256, 260]
        } else {
            &[
                8, 40, 56, 68, 76, 89, 114, 140, 172, 173, 174, 175, 176, 183, 184,
            ]
        };
        for offset in offsets {
            let mut c = b.clone();
            c[0x6000 + offset] ^= if *offset == 114 { 16 } else { 4 };
            fix(&mut c, 0x6000);
            denied(&c);
        }
    }
}

#[test]
fn remapping_requires_an_explicit_policy() {
    for name in [b"DMAR", b"IVRS"] {
        let mut c = fixture(false);
        table(&mut c, 0x6000, name, 48);
        let result = decode(&c, false);
        if cfg!(target_arch = "x86_64") && option_env!("GLENDA_BLK_MSIX") == Some("1") {
            assert!(matches!(result, Err("block MSI-X remapping unsupported")));
        } else {
            assert!(result.unwrap().remapping);
        }
        c[0x6028] ^= 1;
        assert!(decode(&c, false).is_err());
    }
}

#[test]
fn pch_policy_distinguishes_absence_from_damage() {
    let mut b = fixture(true);
    let enabled = option_env!("GLENDA_BLK_MSIX") != Some("0");
    assert_eq!(decode(&b, true).unwrap().pch.is_some(), enabled);
    b[0x3000 + 59 + 13 + 3] = 1;
    fix(&mut b, 0x3000);
    assert_eq!(decode(&b, true).is_err(), enabled);
    table(&mut b, 0x3000, b"APIC", 59);
    let result = decode(&b, true);
    if option_env!("GLENDA_BLK_MSIX") == Some("1") {
        assert!(matches!(result, Err("missing MADT MSI PIC")));
    } else {
        assert!(result.unwrap().pch.is_none());
    }
}

#[test]
fn closed_products_do_not_require_a_pch_domain() {
    let mut b = fixture(true);
    // Well-formed MADT entries but a PCH revision outside the supported profile.
    b[0x3000 + 59 + 13 + 2] = 2;
    fix(&mut b, 0x3000);
    let decode = |bytes: &[u8], allowed| {
        glenda_loader::acpi::parse_for_devices(0x1000, Isa::Loongarch64, 48, allowed, |addr, n| {
            bytes
                .get(addr as usize..addr as usize + n)
                .ok_or("bad address")
        })
        .map(|(_, t)| t.pch)
    };
    for allowed in [0, 2, 4, 6] {
        if option_env!("GLENDA_BLK_MSIX") == Some("1") {
            assert_eq!(
                decode(&b, allowed),
                Err("unsupported MADT interrupt domain")
            );
        } else {
            assert_eq!(decode(&b, allowed), Ok(None));
        }
    }
    b[0x3000 + 9] ^= 1;
    assert_eq!(decode(&b, 0), Err("ACPI checksum"));
}
