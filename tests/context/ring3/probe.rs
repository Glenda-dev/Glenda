//! Only linked by the disposable Q35 test. All CPUs enter the same user
//! translation root with disjoint register values and private data pages.
use super::{BootInfo, Layout, Tables, log, machine};
use crate::paging::{PAGE, USER};
use core::sync::atomic::{AtomicU64, Ordering};

static LEAF: AtomicU64 = AtomicU64::new(0);
static UPDATE: AtomicU64 = AtomicU64::new(0);
static RETIRED: AtomicU64 = AtomicU64::new(0);
static TEST_ROOT: AtomicU64 = AtomicU64::new(0);
static GO: AtomicU64 = AtomicU64::new(0);
static ARRIVED: AtomicU64 = AtomicU64::new(0);
static DONE: AtomicU64 = AtomicU64::new(0);
const CODE: u64 = 0x100000;
const DATA: u64 = 0x200000;

pub(super) fn ring_init(boot: BootInfo<'_>, tables: &mut Tables) -> Result<(), &'static str> {
    let root = tables.private_root()?;
    let code = tables.allocate()?;
    let bytes = include_bytes!("probe.bin");
    assert!(bytes.len() <= PAGE as usize);
    // SAFETY: Each allocation is an exclusively owned, zeroed page. No
    // processor can activate this private root until initialization ends.
    unsafe {
        core::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            tables.page_va(code)? as *mut u8,
            bytes.len(),
        )
    }
    tables.map(root, CODE, code, PAGE, USER | 5, 0)?;
    for cpu in boot.cpus() {
        let i = cpu.index as u64;
        let data = tables.allocate()?;
        unsafe {
            (tables.page_va(data)? as *mut [u64; 2]).write([0xcccc0000 + i, 0xbbbb0000 + i]);
        }
        tables.map(root, DATA + i * PAGE, data, PAGE, USER | 3, 0)?;
    }
    let old = tables.allocate()?;
    let new = tables.allocate()?;
    const SHARED: u64 = 0x300000;
    unsafe {
        (tables.page_va(old)? as *mut u64).write(0x45b5);
        (tables.page_va(new)? as *mut u64).write(0x762c);
    }
    tables.map(root, SHARED, old, PAGE, USER | 1, 0)?;
    // SAFETY: All tables were just allocated from this pool. Validate
    // the exact 4 KiB leaf before retaining its address for the BSP.
    let mut table = root;
    for shift in [39, 30, 21] {
        let slot = tables.page_va(table)? + ((SHARED >> shift) & 511) * 8;
        table = machine::child(unsafe { (slot as *const u64).read_volatile() }).unwrap();
    }
    let slot = tables.page_va(table)? + ((SHARED >> 12) & 511) * 8;
    assert_eq!(
        unsafe { (slot as *const u64).read_volatile() },
        machine::leaf(old, USER | 1, 0, false)
    );
    LEAF.store(slot, Ordering::Release);
    UPDATE.store(machine::leaf(new, USER | 1, 0, false), Ordering::Release);
    TEST_ROOT.store(root, Ordering::Release);
    Ok(())
}

fn probe(i: usize, layout: &Layout) {
    use crate::tasks::{Frame, Trap, run};
    let boot = &layout.boot;
    let root = TEST_ROOT.load(Ordering::Acquire);
    let n = boot.cpu_count() as u64;
    let i = i as u64;
    if i != 0 {
        machine::init_user_cpu(i as usize, boot).unwrap();
    }
    let data = DATA + i * PAGE;
    // SAFETY for all four runs: IF is masked, the current CPU exclusively
    // owns f, stack and LAPIC. Mappings stay fixed until every trap returns.
    let mut f = Frame::new(CODE, data + PAGE);
    f.tls = data;
    f.regs[8] = data + 8;
    f.regs[7] = 0x123456789abc0000 + i;
    ARRIVED.fetch_add(1, Ordering::AcqRel);
    while ARRIVED.load(Ordering::Acquire) != n {
        core::hint::spin_loop()
    }
    assert!(matches!(unsafe { run(&mut f, root) }, Trap::Syscall));
    assert!(
        machine::root() == layout.root
            && f.gs == data + 8
            && f.tls == data
            && f.regs[9] == 0xbbbb0000 + i
            && f.regs[10] == 0xcccc0000 + i
    );
    let deadline = machine::ticks() + boot.clock_hz() / 100;
    machine::arm_timer(deadline).unwrap();
    assert!(matches!(unsafe { run(&mut f, root) }, Trap::Timer));
    assert!(machine::root() == layout.root && f.gs == data + 8 && f.tls == data);
    f.pc = CODE + 64;
    assert!(matches!(unsafe { run(&mut f, root) }, Trap::Syscall));
    assert!(
        f.regs[0] == 0x123456789abc0000 + i
            && f.regs[12] == 0xbbbb0000 + i
            && machine::root() == layout.root
    );
    assert_eq!(f.regs[13], 0x45b5);
    RETIRED.fetch_add(1, Ordering::AcqRel);
    if i == 0 {
        while RETIRED.load(Ordering::Acquire) != n {
            core::hint::spin_loop()
        }
        // SAFETY: The Acquire barrier covers all RETIRED publications,
        // each after restoring kernel CR3. No user root is live here.
        unsafe {
            (LEAF.load(Ordering::Acquire) as *mut u64)
                .write_volatile(UPDATE.load(Ordering::Acquire));
        }
        GO.store(2, Ordering::Release);
    }
    while GO.load(Ordering::Acquire) != 2 {
        core::hint::spin_loop()
    }
    f.pc = CODE + 128;
    assert!(matches!(unsafe { run(&mut f, root) }, Trap::Syscall));
    assert!(f.regs[13] == 0x762c && machine::root() == layout.root);
    DONE.fetch_or(1 << i, Ordering::AcqRel);
}

pub(super) fn dispatch(count: usize, layout: &Layout) {
    assert!((2..=4).contains(&count) && layout.boot.cpus().next().unwrap().flags == 3);
    machine::enable_user_tls().unwrap();
    GO.store(1, Ordering::Release);
    probe(0, layout);
    let mask = (1u64 << count) - 1;
    while DONE.load(Ordering::Acquire) != mask {
        core::hint::spin_loop()
    }
    log(format_args!(
        "GLENDA:RING3 mask={} gs=ok fs=ok ymm=ok timer=ok cr3=ok remap=ok",
        mask
    ));
}

pub(super) fn worker(index: usize, layout: &Layout) {
    while GO.load(Ordering::Acquire) == 0 {
        core::hint::spin_loop()
    }
    probe(index, layout);
}
