//! Run the production VM1 GIC decoder and list reconciliation on the host.
//! Simulate the LR words returned by the CPU after a single execution slice.

use glenda_core::hypervisor::{Host, IrqOp, Vm};
type Result<T> = core::result::Result<T, &'static str>;

#[derive(Default)]
struct Frame {
    lr: [u64; 16],
}

#[path = "../../../kernel/arch/src/aarch64/hypervisor/gic.rs"]
mod gic;

fn root() -> Vm {
    let mut vm = Vm::new(1, 1).unwrap();
    vm.setup(
        Host {
            features: 0x809,
            cpu_mask: 1,
            frequency: 62500000,
            ipa_bits: 32,
        },
        [1, 2, 256, 1, 0, 1, 0, 0x8000000, 0x2030000, 0],
    )
    .unwrap();
    gic::mmio(&mut vm, 0x08000000, 4, Some(2)).unwrap();
    gic::mmio(&mut vm, 0x080a0014, 4, Some(0)).unwrap();
    gic::mmio(&mut vm, 0x080c0014, 4, Some(0)).unwrap();
    gic::mmio(&mut vm, 0x08000104, 4, Some(3 << 16)).unwrap();
    vm
}

#[test]
fn simultaneous_ack_and_old_level_deactivation() {
    let mut vm = root();
    let mut f = Frame::default();
    gic::lines(&mut vm, 3).unwrap();
    gic::load(&vm, 0, &mut f, 2);
    assert_eq!(f.lr[0] as u32, 48);
    let old = f.lr;
    f.lr[0] = 1 << 63 | 48;
    gic::reclaim(&mut vm, 0, &mut f, old).unwrap();
    // An active LR cannot be replaced when there are no spare slots.
    gic::load(&vm, 0, &mut f, 1);
    assert_eq!(f.lr[1], 0);
    gic::load(&vm, 0, &mut f, 2);
    assert_eq!(f.lr[1] as u32, 49);
    let old = f.lr;
    f.lr[0] = 0;
    f.lr[1] = 1 << 63 | 49;
    gic::reclaim(&mut vm, 0, &mut f, old).unwrap();
    assert_eq!(vm.candidate(0, 255).unwrap().intid, 48);
    assert_eq!(gic::mmio(&mut vm, 0x08000304, 4, None), Ok(2 << 16));
}

#[test]
fn active_spi_stays_on_old_cpu_until_dir() {
    let mut vm = root();
    let mut f = Frame::default();
    gic::lines(&mut vm, 1).unwrap();
    gic::load(&vm, 0, &mut f, 1);
    let old = f.lr;
    f.lr[0] = 1 << 63 | 48;
    gic::reclaim(&mut vm, 0, &mut f, old).unwrap();
    gic::mmio(&mut vm, 0x08006180, 8, Some(1)).unwrap();
    assert!(vm.candidate(1, 255).is_none());
    let old = f.lr;
    f.lr[0] = 0;
    gic::reclaim(&mut vm, 0, &mut f, old).unwrap();
    assert_eq!(vm.candidate(1, 255).unwrap().intid, 48);
    assert!(vm.candidate(0, 255).is_none());
}

#[test]
fn virtual_sgi_is_private_and_level_is_separate_from_latch() {
    let mut vm = root();
    gic::mmio(&mut vm, 0x080d0100, 4, Some(1 << 7)).unwrap();
    gic::sgi(&mut vm, 0, 7 << 24 | 2).unwrap();
    assert_eq!(vm.candidate(1, 255).unwrap().intid, 7);
    assert!(vm.candidate(0, 255).is_none());
    gic::lines(&mut vm, 1).unwrap();
    gic::mmio(&mut vm, 0x08000204, 4, Some(1 << 16)).unwrap();
    gic::mmio(&mut vm, 0x08000284, 4, Some(1 << 16)).unwrap();
    assert_eq!(gic::mmio(&mut vm, 0x08000204, 4, None), Ok(1 << 16));
    gic::lines(&mut vm, 0).unwrap();
    assert_eq!(gic::mmio(&mut vm, 0x08000204, 4, None), Ok(0));
}

#[test]
fn invalid_route_does_not_fall_back_to_cpu_zero() {
    let mut vm = root();
    gic::mmio(&mut vm, 0x08006180, 8, Some(1)).unwrap();
    for target in [2, 1 << 8, 1 << 16, 1 << 31, 1 << 32] {
        gic::mmio(&mut vm, 0x08006180, 8, Some(target)).unwrap();
        assert_eq!(gic::mmio(&mut vm, 0x08006180, 8, None), Ok(1));
    }
    for (address, width) in [
        (0x08000106, 4),
        (0x08000104, 2),
        (0x08010000, 4),
        (0x080e0000, 4),
    ] {
        assert!(gic::mmio(&mut vm, address, width, Some(0)).is_err());
    }
    assert_eq!(gic::mmio(&mut vm, 0x08000104, 4, None), Ok(3 << 16));
}

#[test]
fn active_priority_drop_keeps_pending_latch_after_line_release() {
    let mut vm = root();
    let mut f = Frame::default();
    gic::lines(&mut vm, 1).unwrap();
    gic::load(&vm, 0, &mut f, 1);
    let old = f.lr;
    f.lr[0] = 1 << 63 | 48;
    gic::reclaim(&mut vm, 0, &mut f, old).unwrap();
    gic::mmio(&mut vm, 0x08000204, 4, Some(1 << 16)).unwrap();
    gic::lines(&mut vm, 0).unwrap();
    assert!(vm.candidate(0, 255).is_none());
    assert_eq!(gic::mmio(&mut vm, 0x08000204, 4, None), Ok(1 << 16));
    let old = f.lr;
    f.lr[0] = 0;
    gic::reclaim(&mut vm, 0, &mut f, old).unwrap();
    assert_eq!(vm.candidate(0, 255).unwrap().intid, 48);
    gic::mmio(&mut vm, 0x08000284, 4, Some(1 << 16)).unwrap();
    assert!(vm.candidate(0, 255).is_none());
}
