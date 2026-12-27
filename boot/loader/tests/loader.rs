//! Independent host-side fixtures. Hardware control transfer is tested by QEMU.

use glenda_loader::{
    FIRST_PC, IMAGE, PAGE, WORKSPACE,
    image::Image,
    index::{INDEX_FILE, Index, MAX_ITEMS},
    memory::{
        EXECUTE, INFO_BYTES, Layout, MMIO, MODULE, MODULE_FLAGS, READ, Record, Region, WRITE,
    },
    paging,
    platform::{Isa, Platform},
};
use r_efi::efi;
use sha2::{Digest, Sha256};

const G: usize = PAGE as usize;

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

// Two file-backed instruction locations, plus a separate RW data/BSS page.
fn payload(machines: &[u16]) -> Vec<u8> {
    let mut bytes = vec![0; (1 + machines.len() * 3) * G];
    bytes[..6].copy_from_slice(&[0xfa, 0x70, 0x0e, 0x1f, 1, 0]);
    bytes[6] = machines.len() as u8;
    for (i, &machine) in machines.iter().enumerate() {
        let file = (1 + i * 3) * G;
        let rec = 8 + i * 24;
        put16(&mut bytes, rec, machine);
        bytes[rec + 4..rec + 6].copy_from_slice(&[2, 1]);
        put64(&mut bytes, rec + 8, file as u64);
        put64(&mut bytes, rec + 16, 3 * PAGE);
        let elf = &mut bytes[file..];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        put16(elf, 16, 2);
        put16(elf, 18, machine);
        elf[20] = 1;
        put64(elf, 24, IMAGE);
        put64(elf, 32, 64);
        put16(elf, 52, 64);
        put16(elf, 54, 56);
        put16(elf, 56, 2);
        for (index, permissions, length) in [(0, 5, 260), (1, 6, 1)] {
            let ph = &mut elf[64 + 56 * index..];
            ph[0] = 1;
            ph[4] = permissions;
            put64(ph, 8, PAGE * (1 + index) as u64);
            put64(ph, 16, IMAGE + index as u64 * PAGE);
            put64(ph, 32, length);
            put64(ph, 40, PAGE);
            put64(ph, 48, PAGE);
        }
        elf[G] = machine as u8;
        elf[G + 0x100] = 0x55;
        elf[2 * G] = 0xff;
    }
    bytes
}

#[test]
fn selects_exact_architecture_and_zeroes_bss() {
    let blob = payload(&[62, 183, 243, 258]);
    for machine in [62, 183, 243, 258] {
        let image = Image::parse(&blob, machine).unwrap();
        let mut memory = [0xcc; 2 * G];
        image.load(&mut memory).unwrap();
        assert_eq!(image.entry, IMAGE);
        assert_eq!(memory[0], machine as u8);
        assert_eq!(memory[0x100], 0x55);
        assert_eq!(memory[G], 0xff);
        assert!(memory[G + 1..].iter().all(|b| *b == 0));
        assert!(image.load(&mut memory[..G]).is_err());
    }
    assert!(Image::parse(&payload(&[183, 243]), 62).is_err());
}

#[test]
fn rejects_truncated_ambiguous_or_inconsistent_containers() {
    let blob = payload(&[183, 243]);
    for cut in [0, 4, 7, 8, 24, 55, G, blob.len() - 1] {
        assert!(Image::parse(&blob[..cut], 183).is_err());
    }
    for offset in [0, 4, 7, 8, 10, 11, 12, 13, 14, 15, 16, G + 18, 4 * G + 18] {
        let mut bad = blob.clone();
        bad[offset] ^= 1;
        assert!(Image::parse(&bad, 183).is_err(), "field {offset}");
    }
    assert!(Image::parse(&payload(&[183, 183]), 183).is_err());
    assert!(Image::parse(&payload(&[243, 183]), 183).is_err());
    assert!(Image::parse(&payload(&[3, 183]), 183).is_err());
    let mut trailing = blob.clone();
    trailing.push(0);
    assert!(Image::parse(&trailing, 183).is_err());
    for (off, value) in [(40, PAGE), (16, u64::MAX - 4095), (24, u64::MAX)] {
        let mut bad = blob.clone();
        put64(&mut bad, off, value);
        assert!(Image::parse(&bad, 183).is_err());
    }
}

#[test]
fn checks_both_entries_alignment_and_program_header_overflow() {
    let blob = payload(&[243]);
    for (off, value) in [
        (24, IMAGE + 1),
        (24, u64::MAX - 1),
        (24, IMAGE + PAGE),
        (72, PAGE + 1),
        (80, 0x8020_0000),
        (96, 3 * PAGE),
        (96, 256),
        (104, u64::MAX),
        (112, 3),
        (136, IMAGE),
    ] {
        let mut bad = blob.clone();
        put64(&mut bad, G + off, value);
        assert!(Image::parse(&bad, 243).is_err(), "ELF offset {off}");
    }
    for (off, value) in [(16, 3), (64, 3), (68, 7), (68, 4), (68, 1)] {
        let mut bad = blob.clone();
        bad[G + off] = value;
        assert!(Image::parse(&bad, 243).is_err());
    }
}

fn manifest(kernel: &[u8], module: &[u8], count: usize) -> String {
    let sum = Sha256::digest(module);
    let entries = (2..2+count).map(|id| format!(
        r#"{{"id":{id},"name":"glenda.driver-{id}","mode":"user","file":"m{id:07}.fat","sha256":"{sum:x}"}}"#
    )).collect::<Vec<_>>().join(",");
    format!(
        r#"{{"version":1,"abi":1,"revision":7,"kernel":"kernel.fatelf","sha256":"{:x}","modules":[{entries}]}}"#,
        Sha256::digest(kernel)
    )
}

#[test]
fn optional_native_call_is_specific_to_the_unbound_boot_product() {
    let native = manifest(&[], &[], 0);
    assert!(Index::parse(native.as_bytes()).unwrap().native_users());
    let routes = ["[2,3,4]"; 27].join(",");
    let bound = native.replace(
        r#""modules""#,
        &format!(r#""bindings":{{"catalog":"signed","routes":[{routes}]}},"modules""#),
    );
    assert!(!Index::parse(bound.as_bytes()).unwrap().native_users());
}

#[test]
fn verifies_entire_containers_and_requires_dynamic_modules() {
    let kernel = payload(&[183, 243]);
    let mut module = kernel.clone();
    put16(&mut module, G + 16, 3);
    put16(&mut module, 4 * G + 16, 3);
    // One GNU C++ slice, one generic System V slice.
    module[10] = 3;
    module[G + 7] = 3;
    let text = manifest(&kernel, &module, 1);
    let index = Index::parse(text.as_bytes()).unwrap();
    let item = &index.modules[0];
    assert_eq!(item.id, 2);
    assert_eq!(item.name, "glenda.driver-2");
    assert_eq!(item.file, "m0000002.fat");
    index.check_kernel(&kernel).unwrap();
    assert!(index.check_kernel(&module).is_err());
    item.check(&module, 183).unwrap();
    item.check(&module, 243).unwrap();
    assert!(item.check(&module, 62).is_err());
    assert!(Image::parse(&module, 183).is_err());

    // Corruption in the other slice must still invalidate the digest.
    module[4 * G + 16] = 2;
    assert_eq!(
        item.check(&module, 183),
        Err("boot payload SHA-256 mismatch")
    );
    let mixed = manifest(&kernel, &module, 1);
    let index = Index::parse(mixed.as_bytes()).unwrap();
    assert!(index.modules[0].check(&module, 183).is_err());
    assert!(index.modules[0].check(&module, 243).is_err());
}

#[test]
fn checks_manifest_shape_count_and_unique_ids_and_names() {
    let text = manifest(&[], &[], 2);
    for bad in [
        text.replace("kernel.fatelf", "../kernel.fatelf"),
        text.replace("m0000002.fat", "m0000003.fat"),
        text.replace("driver-3", "driver-2"),
        text.replace("glenda.driver-2", "boot.index"),
        text.replace("driver-3", ".driver-3"),
        text.replace("user", "unknown"),
        text.replace(r#""id":3"#, r#""id":4"#),
        text.replace(r#""revision":7"#, r#""revision":8"#),
        text.replace(r#""abi":1"#, r#""abi":1,"abi":1"#),
        text.replace(r#""version":1"#, r#""version":1,"ignored":1"#),
        format!("{text}[]"),
        manifest(&[], &[], MAX_ITEMS),
    ] {
        assert!(Index::parse(bad.as_bytes()).is_err());
    }
    for n in [0, MAX_ITEMS - 1] {
        let text = manifest(&[], &[], n);
        assert_eq!(Index::parse(text.as_bytes()).unwrap().modules.len(), n);
    }
    let upper = text.replace("e3b0c442", "E3B0C442");
    let index = Index::parse(upper.as_bytes()).unwrap();
    assert_eq!(index.check_kernel(&[]), Err("invalid SHA-256 field"));
}

fn descriptor(pa: u64, pages: u64, kind: u32) -> efi::MemoryDescriptor {
    efi::MemoryDescriptor {
        r#type: kind,
        physical_start: pa,
        number_of_pages: pages,
        virtual_start: 0,
        attribute: efi::MEMORY_WB,
    }
}

#[test]
fn merges_coalesced_firmware_ranges_and_preserves_handoff_ownership() {
    let blob = payload(&[243]);
    let image = Image::parse(&blob, 243).unwrap();
    let platform = Platform {
        fw_cfg: None,
        local_apic: None,
        isa: Isa::Riscv64,
        cpus: [13, 4].into_iter().collect(),
        clock_hz: 10_000_000,
        pa_bits: 48,
        nonce: 456,
        gic: None,
        hardware: glenda_boot_options::hardware::Inventory {
            console: glenda_boot_options::hardware::Console {kind:1, width:1, shift:0, address:0x1234_5000},
            ..Default::default()
        },
    };
    let layout = Layout::new(&platform, 128).unwrap();
    let mut storage = vec![0; INFO_BYTES + G];
    let padding = storage.as_ptr().align_offset(G);
    let info = &mut storage[padding..padding + INFO_BYTES];
    let pa = info.as_ptr() as u64;
    let mut record = Record::new(
        info,
        &layout,
        &platform,
        &image,
        0x8000_0000,
        128,
        0x9010_0000,
    )
    .unwrap();
    let firmware = [
        descriptor(pa, layout.bytes / PAGE, efi::LOADER_DATA),
        descriptor(0x9000_0000, 512, efi::LOADER_CODE),
        descriptor(0x8000_0000, 2, efi::LOADER_DATA),
        descriptor(0x8100_0000, 256, efi::CONVENTIONAL_MEMORY),
    ];
    record.finish(firmware.into_iter()).unwrap();
    let total = record.header.total as usize;
    let ranges = record.mappings();
    assert!(ranges.windows(2).all(|w| w[0].pa + w[0].bytes <= w[1].pa));
    assert_eq!(ranges.iter().filter(|r| r.kind == 1).count(), 1);
    assert!(
        ranges
            .iter()
            .any(|r| r.kind == 1 && r.pa == 0x8100_0000 && r.va == 0 && r.flags == 0)
    );
    assert!(
        ranges
            .iter()
            .any(|r| r.pa == 0x9010_0000 && r.va == r.pa && r.flags == 5)
    );
    assert_eq!(total, 256 + 2 * 64 + ranges.len() * 48);

    let field = |i: usize| u64::from_le_bytes(info[i..i + 8].try_into().unwrap());
    assert_eq!(&info[..4], b"GBI1");
    assert_eq!(field(32), pa);
    assert_eq!(field(40), WORKSPACE);
    assert_eq!(field(168), FIRST_PC);
    assert_eq!(field(56), 13);
    assert_eq!(field(256), 13);
    assert_eq!(field(320), 4);
    assert_eq!(field(256 + 24), layout.boot_stack_top());
    assert_eq!(field(192) - field(184), PAGE);
    assert!(info[232..256].iter().all(|&x| x == 0));
}

#[test]
fn hands_off_read_only_modules_with_distinct_padded_names() {
    let blob = payload(&[183]);
    let image = Image::parse(&blob, 183).unwrap();
    let platform = Platform {
        fw_cfg: None,
        local_apic: None,
        isa: Isa::Arm64,
        cpus: [0].into_iter().collect(),
        clock_hz: 1_000_000,
        pa_bits: 48,
        nonce: 99,
        gic: None,
        hardware: glenda_boot_options::hardware::Inventory {
            console: glenda_boot_options::hardware::Console {kind:2, width:4, shift:0, address:0x0890_0000},
            ..Default::default()
        },
    };
    let layout = Layout::new(&platform, 50).unwrap();
    let mut storage = vec![0; layout.bytes as usize + 4 * G];
    let padding = storage.as_ptr().align_offset(G);
    let (workspace, files) = storage[padding..].split_at_mut(layout.bytes as usize);
    let info = &mut workspace[..INFO_BYTES];
    info.fill(0xcc);
    let mut record = Record::new(
        info,
        &layout,
        &platform,
        &image,
        0x8000_0000,
        50,
        0x9010_0000,
    )
    .unwrap();
    assert!(record.attach(1, INDEX_FILE, &files[1..10]).is_err());
    assert!(record.attach(2, "glenda.driver", &files[..10]).is_err());
    record.attach(1, INDEX_FILE, &files[..157]).unwrap();
    record
        .attach(2, "glenda.driver", &files[G..2 * G + 1])
        .unwrap();
    let start = files.as_ptr() as u64;
    record
        .finish([descriptor(start, 3, efi::LOADER_DATA)].into_iter())
        .unwrap();
    let mut modules = record.mappings().iter().filter(|r| r.kind == MODULE);
    for (offset, span) in [(0, PAGE), (PAGE, 2 * PAGE)] {
        let region = modules.next().unwrap();
        assert_eq!(region.pa, start + offset);
        assert_eq!(region.va, IMAGE + 0x2000_0000 + offset);
        assert_eq!(region.bytes, span);
        assert_eq!(region.flags, 33);
    }
    assert!(modules.next().is_none());
    let total = record.header.total as usize;
    let half = |i: usize| u16::from_le_bytes(info[i..i + 2].try_into().unwrap());
    let word = |i: usize| u32::from_le_bytes(info[i..i + 4].try_into().unwrap()) as usize;
    let wide = |i: usize| u64::from_le_bytes(info[i..i + 8].try_into().unwrap());
    assert_eq!(word(148), 2);
    let table = word(144);
    let mem_end = word(128) + word(132) * 48;
    assert!(info[mem_end..table].iter().all(|&b| b == 0));
    let mut last = table + 2 * 48;
    for (id, kind, name, bytes) in [(1, 2, INDEX_FILE, 157), (2, 1, "glenda.driver", PAGE + 1)] {
        let off = table + (id - 1) * 48;
        assert_eq!(word(off), id);
        assert_eq!(half(off + 4), kind);
        assert_eq!(half(off + 6), 1);
        let pa = start + (id - 1) as u64 * PAGE;
        assert_eq!(wide(off + 8), pa);
        assert_eq!(wide(off + 16), bytes);
        let region = (word(128)..mem_end)
            .step_by(48)
            .find(|&r| wide(r) == pa)
            .unwrap();
        assert_eq!(word(region + 36), id);
        let name_off = word(off + 24);
        assert!(name_off.is_multiple_of(8));
        assert!(info[last..name_off].iter().all(|&b| b == 0));
        assert_eq!(half(off + 28) as usize, name.len());
        assert!(info[off + 30..off + 48].iter().all(|&b| b == 0));
        last = name_off + name.len();
        assert_eq!(&info[name_off..last], name.as_bytes());
    }
    assert_eq!(total, last.next_multiple_of(8));
    assert!(info[last..total].iter().all(|&b| b == 0));
}

#[test]
fn walks_bootstrap_tables_and_checks_wx_and_device_attributes() {
    const ROOT: u64 = 0x8100_0000;
    for isa in [Isa::Arm64, Isa::Riscv64, Isa::Loongarch64] {
        let mut tables = vec![0u64; 512 * 16];
        let regions = [
            Region::new(0x8020_0000, IMAGE, PAGE, 2, READ | EXECUTE),
            Region::new(0x8020_1000, IMAGE + PAGE, PAGE, 2, READ | WRITE),
            Region::new(
                0x2400_0000,
                IMAGE + PAGE * 2,
                PAGE,
                MMIO,
                READ | WRITE,
            ),
            Region::new(0x8020_3000, IMAGE + PAGE * 3, PAGE, MODULE, MODULE_FLAGS),
            Region::new(0x8110_0000, 0x8110_0000, PAGE, 9, READ | EXECUTE),
        ];
        paging::build(isa, ROOT, bytemuck::cast_slice_mut(&mut tables), &regions).unwrap();
        for region in regions {
            let arm = isa == Isa::Arm64;
            let dual = arm || isa == Isa::Loongarch64;
            let mut table = if dual && region.va < IMAGE { 512 } else { 0 };
            let levels = if dual { 4 } else { 3 };
            for i in (0..levels).rev() {
                let slot = ((region.va >> (12 + i * 9)) & 511) as usize;
                let pte = tables[table + slot];
                let pa = if dual {
                    pte & 0x0000_ffff_ffff_f000
                } else {
                    (pte >> 10) << 12
                };
                if i != 0 {
                    table = (pa - ROOT) as usize / 8;
                    continue;
                }
                assert_eq!(pa, region.pa);
                if arm {
                    assert_ne!(pte & (1 << 54), 0);
                    assert_eq!(pte & (1 << 53) == 0, region.flags & EXECUTE != 0);
                    assert_eq!(pte & (1 << 7) == 0, region.flags & WRITE != 0);
                    assert_eq!(pte >> 2 & 7, u64::from(region.kind == MMIO));
                } else if isa == Isa::Loongarch64 {
                    assert_eq!(pte & 13, 1);
                    assert_eq!(pte & (1 << 62) == 0, region.flags & EXECUTE != 0);
                    assert_eq!(pte & 2 != 0, region.flags & WRITE != 0);
                    assert_eq!(pte >> 4 & 3, u64::from(region.kind != MMIO));
                } else {
                    assert_eq!(pte >> 1 & 7, u64::from(region.flags & 7));
                    assert_eq!(pte & (1 << 4), 0);
                }
            }
        }
        for invalid in [
            vec![regions[0], regions[0]],
            vec![Region::new(ROOT, IMAGE, PAGE, 2, 7)],
            vec![Region::new(ROOT, IMAGE, PAGE, 2, MODULE_FLAGS)],
            vec![Region::new(ROOT, IMAGE, PAGE, MODULE, READ | WRITE)],
            vec![Region::new(ROOT, IMAGE, PAGE, MODULE, READ | EXECUTE)],
            vec![Region::new(ROOT, IMAGE + 1, PAGE, 2, 3)],
            vec![Region::new(ROOT, u64::MAX - (PAGE - 1), PAGE, 2, 3)],
        ] {
            assert!(
                paging::build(isa, ROOT, bytemuck::cast_slice_mut(&mut tables), &invalid).is_err()
            );
        }
        assert!(
            paging::build(
                isa,
                ROOT,
                bytemuck::cast_slice_mut(&mut tables[..512]),
                &regions
            )
            .is_err()
        );
    }
}

#[test]
fn local_apic_maps_only_the_active_bsp_mmio_page() {
    use glenda_loader::amd64::apic_window;
    assert_eq!(apic_window(0xfee0_0900, 36), Ok(Some(0xfee0_0000)));
    assert_eq!(apic_window(0xfee0_0d00, 48), Ok(None));
    for invalid in [
        0x900,
        0xfee0_0800,
        0xfee0_0100,
        0xfee0_0901,
        1 << 36 | 0x900,
    ] {
        assert!(apic_window(invalid, 36).is_err());
    }
}

#[test]
fn sipi_workspace_is_low_exclusive_and_never_a_free_grant() {
    let blob = payload(&[62]);
    let image = Image::parse(&blob, 62).unwrap();
    let platform = Platform {
        fw_cfg: None,
        local_apic: Some(0xfee0_0000),
        isa: Isa::X86_64,
        cpus: [9, 27].into_iter().collect(),
        clock_hz: 1_000_000_000,
        pa_bits: 48,
        nonce: 123,
        gic: None,
        hardware: glenda_boot_options::hardware::Inventory {
            console: glenda_boot_options::hardware::Console {kind:3, width:1, shift:0, address:0x2f8},
            ..Default::default()
        },
    };
    let layout = Layout::new(&platform, 36).unwrap();
    let mut storage = vec![0; INFO_BYTES + G];
    let padding = storage.as_ptr().align_offset(G);
    let info = &mut storage[padding..padding + INFO_BYTES];
    let mut record = Record::new(
        info,
        &layout,
        &platform,
        &image,
        0x8000_0000,
        36,
        0x9000_0000,
    )
    .unwrap();
    for pa in [0, 1, 0x9e001, 0x9f000, 0x100000, u64::MAX] {
        assert!(record.ap_startup(pa).is_err());
    }
    record.ap_startup(0x81000).unwrap();
    assert!(record.ap_startup(0x91000).is_err());
    record
        .finish([descriptor(0x80000, 4, efi::CONVENTIONAL_MEMORY)].into_iter())
        .unwrap();
    let low = record
        .mappings()
        .iter()
        .filter(|r| r.pa < 0x100000)
        .map(|r| (r.pa, r.bytes, r.kind, r.flags))
        .collect::<Vec<_>>();
    assert_eq!(
        low,
        [
            (0x80000, PAGE, 1, 0),
            (0x81000, 2 * PAGE, 4, 3),
            (0x83000, PAGE, 1, 0)
        ]
    );
}
