//! Host checks exercise the same read-only selection and activation code as EFI.
#[path = "../src/uefi/pci.rs"]
#[allow(dead_code)]
mod pci;

use glenda_boot_options::hardware::{PCI, Region};
use glenda_loader::{
    Result,
    acpi::Ecam,
    amd64::{virtio_pci, virtio_slot},
};
use pci::Plan;

const LOCATION: [usize; 4] = [0x1234, 0x83, 31, 7];
const MCFG: [Ecam; 1] = [Ecam {
    base: 0x40000000,
    segment: 0x1234,
    first: 128,
    last: 143,
}];

fn header(id: u16) -> [u8; 256] {
    let mut config = [0u8; 256];
    config[..2].copy_from_slice(&0x1af4u16.to_le_bytes());
    config[2..4].copy_from_slice(&(0x1040 + id).to_le_bytes());
    config[4] = 0x40;
    config[6] = 16;
    config[14] = 0x80;
    // BAR0 is 32 bit. BAR2/3 is a prefetchable 64-bit BAR.
    config[16..20].copy_from_slice(&0x20000000u32.to_le_bytes());
    config[24..32].copy_from_slice(&0x1_0000_000cu64.to_le_bytes());
    config[52] = 64;
    for (i, (kind, bar, off, len)) in [
        (3, 0, 0x110u32, 1u32),
        (1, 2, 0x148, 64),
        (4, 0, 0x200, 16),
        (2, 2, 0x800, 0x80),
    ]
    .into_iter()
    .enumerate()
    {
        let at = 64 + 20 * i;
        config[at..at + 5].copy_from_slice(&[
            9,
            if i == 3 { 0 } else { at as u8 + 20 },
            20,
            kind,
            bar,
        ]);
        config[at + 8..at + 12].copy_from_slice(&off.to_le_bytes());
        config[at + 12..at + 16].copy_from_slice(&len.to_le_bytes());
    }
    config[140] = 8;
    config
}

fn resource(index: u8) -> Result<[u8; 46]> {
    let mut d = [0u8; 46];
    d[..4].copy_from_slice(&[0x8a, 43, 0, 0]);
    let (bits, pa, translation) = match index {
        0 => (32, 0x30000000u64, 0u64.wrapping_sub(0x10000000)),
        2 => (64, 0x1_0000_0000, 0),
        _ => return Err("unknown BAR"),
    };
    d[6] = bits;
    d[14..22].copy_from_slice(&pa.to_le_bytes());
    d[30..38].copy_from_slice(&translation.to_le_bytes());
    d[38..46].copy_from_slice(&4096u64.to_le_bytes());
    Ok(d)
}

#[test]
fn split_bars_translated_host_addresses_and_nonzero_function() {
    let mut reads = vec![];
    let mut p = Plan::new(1).unwrap();
    p.consider(5, &header(2), LOCATION, &MCFG, |i| {
        reads.push(i);
        resource(i)
    })
    .unwrap();
    assert_eq!(reads, [0, 2]);
    let [Some(dev), None, None] = p.devices() else {
        panic!("unexpected inventory")
    };
    assert_eq!(
        (dev.id, dev.transport, dev.bdf, dev.irq, dev.multiplier),
        (2, PCI, 0x123483ff, 0, 8)
    );
    assert_eq!(
        dev.regions.map(|r| (r.pa, r.va, r.bytes)),
        [
            (0x1_0000_0148, 0, 64),
            (0x1_0000_0800, 0, 128),
            (0x30000110, 0, 1),
            (0x30000200, 0, 16)
        ]
    );
    let mut mapped = p.devices();
    mapped[0].as_mut().unwrap().regions[0].va = 0xffff0000;
    let mut writes = vec![];
    p.enable(&mapped, |io, value| {
        writes.push((io, value));
        Ok(())
    })
    .unwrap();
    assert_eq!(writes, [(5, 0x446)]);
}

#[test]
fn allow_mask_and_missing_or_ambiguous_devices() {
    assert!(Plan::<u8>::new(8).is_err());
    let mut p = Plan::new(1).unwrap();
    for identity in [
        [0xf4, 0x1a, 0x41, 0x10],
        [0xf4, 0x1a, 0x44, 0x10],
        [0xf4, 0x1a, 0, 0x10],
        [0xab, 0xcd, 0x42, 0x10],
    ] {
        let mut c = [0u8; 256];
        c[..4].copy_from_slice(&identity);
        p.consider(0, &c, [usize::MAX; 4], &MCFG, |_| {
            panic!("queried unselected BAR")
        })
        .unwrap();
    }
    assert_eq!(p.devices(), [None; 3]);
    p.enable(&[None; 3], |_, _| panic!("unauthorized command"))
        .unwrap();
    for pos in [
        [0x1234, 127, 0, 0],
        [0, 131, 0, 0],
        [0x1234, 131, 32, 0],
        [0x1234, 131, 0, 8],
        [65536, 0, 0, 0],
        [0, 256, 0, 0],
    ] {
        assert!(p.consider(0, &header(2), pos, &MCFG, resource).is_err());
    }
    assert!(
        p.consider(0, &header(2), LOCATION, &[MCFG[0]; 2], resource)
            .is_err()
    );
    p.consider(0, &header(2), [1, 1, 0, 0], &[], resource)
        .unwrap();
    assert!(
        p.consider(1, &header(2), LOCATION, &MCFG, resource)
            .is_err()
    );
    assert_eq!(virtio_slot([0xf4, 0x1a, 0x41, 0x10]), Some(1));
}

#[test]
fn reject_missing_unusable_and_short_firmware_resources() {
    let c = header(1);
    assert!(virtio_pci(&c, 0, |_| Err("unsupported")).is_err());
    for (at, value) in [
        (0, 0),
        (1, 42),
        (3, 1),
        (6, 64),
        (14, 1),
        (30, 1),
        (39, 0),
        (39, 1),
        (39, 3),
    ] {
        assert!(
            virtio_pci(&c, 0, |i| {
                let mut d = resource(i)?;
                if i == 0 {
                    d[at] = value;
                }
                Ok(d)
            })
            .is_err(),
            "descriptor {at}"
        );
    }
    for (at, value) in [
        (0, 0),
        (6, 0),
        (14, 1),
        (16, 1),
        (16, 2),
        (52, 63),
        (52, 252),
        (65, 64),
        (65, 68),
        (66, 0),
        (66, 200),
        (68, 6),
        (68, 3),
        (87, 3),
        (88, 5),
        (92, 1),
        (96, 55),
        (116, 11),
        (126, 19),
        (133, 16),
        (140, 1),
        (140, 6),
    ] {
        let mut bad = c;
        bad[at] = value;
        assert!(virtio_pci(&bad, 0, resource).is_err(), "configuration {at}");
    }
    let mut overlap = c;
    overlap[112..116].copy_from_slice(&0x110u32.to_le_bytes());
    assert!(virtio_pci(&overlap, 0, resource).is_err());
    let mut rng = header(4);
    rng[107] = 5;
    rng[140] = 0;
    let d = virtio_pci(&rng, 0, resource).unwrap();
    assert_eq!(d.regions[3], Region::default());
    assert_eq!(d.multiplier, 0);
    rng[2] = 0x41;
    assert!(virtio_pci(&rng, 0, resource).is_err());
}

#[test]
fn activation_rechecks_identity_and_rolls_back_failed_commands() {
    let mut p = Plan::new(3).unwrap();
    p.consider(11, &header(2), LOCATION, &MCFG, resource)
        .unwrap();
    assert!(
        p.consider(12, &header(1), [1, 2, 3, 4], &[], resource)
            .is_err()
    );
    let mut other = header(1);
    other[19] += 1;
    other[27] += 1;
    p.consider(12, &other, [1, 2, 3, 4], &[], |i| {
        let mut d = resource(i)?;
        d[17] += 1;
        Ok(d)
    })
    .unwrap();
    let mut changed = p.devices();
    changed[1].as_mut().unwrap().bdf ^= 1;
    assert!(
        p.enable(&changed, |_, _| panic!("wrote before complete validation"))
            .is_err()
    );
    let mut writes = vec![];
    assert!(
        p.enable(&p.devices(), |io, value| {
            writes.push((io, value));
            if io == 12 && value != 0x40 {
                Err("firmware failure")
            } else {
                Ok(())
            }
        })
        .is_err()
    );
    assert_eq!(writes, [(11, 0x446), (12, 0x446), (12, 0x40), (11, 0x40)]);
}

#[test]
fn exclude_only_the_boot_block_controller() {
    let config = header(2);
    let block = config[..4].try_into().unwrap();
    let mut plan = Plan::for_firmware(1).unwrap();
    assert!(pci::eligible(1, block, 7, None));
    assert!(pci::eligible(1, block, 7, Some(99)));
    assert!(pci::eligible(
        3,
        header(1)[..4].try_into().unwrap(),
        7,
        Some(7)
    ));
    for handle in [7, 11, 12] {
        if !pci::eligible(1, block, handle, Some(7)) {
            assert_eq!(handle, 7);
            assert_eq!(plan.devices(), [None; 3]);
            continue;
        }
        let result = plan.consider(handle, &config, [0, 0, handle, 0], &[], resource);
        if handle == 12 {
            assert_eq!(result, Err("ambiguous VirtIO PCI function"));
        } else {
            result.unwrap();
        }
    }
    assert_eq!(plan.devices()[0].unwrap().bdf, 11 << 3);
    let mut writes = Vec::new();
    plan.enable(&plan.devices(), |handle, _| {
        writes.push(handle);
        Ok(())
    })
    .unwrap();
    assert_eq!(writes, [11]);
}

#[test]
fn msix_uses_private_translated_bar_and_rejects_overlap() {
    for id in [2, 4] {
        check_msix(id);
    }
}
fn check_msix(id: u16) {
    use glenda_loader::amd64::virtio_with_irq;
    let mut c = header(id);
    c[20..24].copy_from_slice(&0x50000000u32.to_le_bytes());
    c[125] = 144;
    c[144..156].copy_from_slice(&[0x11, 0, 1, 0, 1, 0, 0, 0, 1, 8, 0, 0]);
    let desc = |i| {
        if i != 1 {
            return resource(i);
        }
        let mut d = resource(0)?;
        d[14..22].copy_from_slice(&0x60000000u64.to_le_bytes());
        Ok(d)
    };
    // Exercise the probe mask actually used by both read-only EFI passes.
    let mut requested = vec![];
    let mut plan = Plan::for_firmware(5).unwrap();
    plan.consider(9, &c, LOCATION, &MCFG, |i| {
        requested.push(i);
        desc(i)
    })
    .unwrap();
    let expected = if id == 2 {
        cfg!(any(target_arch = "x86_64", target_arch = "loongarch64"))
            && option_env!("GLENDA_BLK_MSIX") != Some("0")
    } else {
        cfg!(target_arch = "x86_64") && option_env!("GLENDA_RNG_MSIX") == Some("1")
    };
    assert_eq!(requested.contains(&1), expected);
    let mut ignored = Plan::for_firmware(if id == 2 { 4 } else { 1 }).unwrap();
    ignored
        .consider(9, &c, LOCATION, &MCFG, |_| panic!("unselected device"))
        .unwrap();

    let mut read = vec![];
    let (d, x) = virtio_with_irq(
        &c,
        15,
        |i| {
            read.push(i);
            desc(i)
        },
        true,
    )
    .unwrap();
    let x = x.unwrap();
    assert_eq!(read, [0, 2, 1]);
    assert_eq!(d.bdf, x.bdf);
    assert_eq!((x.table.pa, x.table.bytes), (0x60000000, 32));
    assert_eq!((x.pending.pa, x.pending.bytes), (0x60000800, 8));
    assert_eq!(virtio_with_irq(&c, 15, resource, false).unwrap().1, None);
    for (i, v) in [(145, 148), (147, 0x80), (148, 6), (153, 0), (145, 144)] {
        let mut bad = c;
        bad[i] = v;
        assert!(virtio_with_irq(&bad, 15, desc, true).is_err());
    }
    c[145] = 160;
    c[160] = 5;
    c[162] = 1;
    assert!(virtio_with_irq(&c, 15, desc, true).is_err());
}

#[test]
fn missing_msix_cannot_hide_an_active_msi_owner() {
    use glenda_loader::amd64::virtio_with_irq;
    let mut c = header(2);
    c[125] = 144;
    c[144] = 5;
    assert!(virtio_with_irq(&c, 8, resource, true).unwrap().1.is_none());
    c[146] = 1;
    assert_eq!(virtio_with_irq(&c, 8, resource, true), Err("PCI MSI owned"));
}
