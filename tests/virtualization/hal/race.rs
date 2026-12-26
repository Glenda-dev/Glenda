//! Standalone VHE test. The first guest CPU begins a device reservation;
//! the second enters the actual translation fault path before completion.
//! Use real VM calls for data and release stores. This is neither Linux
//! nor a second production boot policy.
use super::*;
use glenda_core::{
    cspace::{STALE, Space},
    hypervisor::{Domain, Leaf, Lease, Loan, PinnedRam, Sources},
};
use hypervisor::{
    Config,
    demand::{Fill, GPA},
};

const TARGET: u64 = GPA - 256;
const STATUS: u64 = GPA + 4096;
const USED: u64 = GPA + 8192;

global_asm!(
    r#"
.section .rodata
.balign 16
.globl race_payload
.globl race_end
race_payload:
    mov x10,#0x0a000000
    mov w11,#1
    str w11,[x10]
    mov x0,#0xc4000000
    add x0,x0,#3
    mov x1,#1
    adr x2,secondary
    mov x3,#0
    hvc #0
    cbnz x0,failed
    mov x0,#0x84000000
    add x0,x0,#2
    hvc #0
    b failed
secondary:
    mov x10,#0x0a000000
    mov x12,#0x46000000
    add x12,x12,#4096
    ldr w13,[x12]
    cbnz w13,failed
    mov w11,#2
    str w11,[x10]
    add x13,x12,#8192
    ldarh w14,[x13]
    cmp w14,#1
    b.ne failed
    ldrb w14,[x12,#4096-1]
    cbnz w14,failed
    ldr w14,[x13,#4]
    cmp w14,#7
    b.ne failed
    add x15,x12,#4096
    ldrb w14,[x15]
    cbnz w14,failed
    sub x15,x12,#256
    mov x16,#0
1:
    ldrb w14,[x15,x16]
    and w17,w16,#255
    cmp w14,w17
    b.ne failed
    add x16,x16,#1
    cmp x16,#4096
    b.ne 1b
    mov w11,#3
    str w11,[x10]
    ldarh w14,[x13]
    cmp w14,#1
    b.ne failed
    ldr w14,[x12]
    cbnz w14,failed
    mov w11,#4
    str w11,[x10]
    mov x0,#0x84000000
    add x0,x0,#8
    hvc #0
failed:
    mov x10,#0x0a000000
    mov w11,#255
    str w11,[x10]
    b failed
race_end:
"#
);
unsafe extern "C" {
    static race_payload: u8;
    static race_end: u8;
}

struct Page(Leaf, u64);
impl PinnedRam for Page {
    fn leaf(&self) -> Leaf {
        self.0
    }
    fn read(&mut self, _: u64, _: &mut [u8]) -> Result<(), i64> {
        unreachable!()
    }
    fn write(&mut self, off: u64, data: &[u8]) -> Result<(), i64> {
        assert!(off + data.len() as u64 <= 4096);
        // SAFETY: the standalone controller exclusively holds these
        // identity-mapped QEMU frames until it returns to the guest.
        unsafe {
            let p = (self.1 + off) as *mut u8;
            if data.len() == 2 {
                let val = u16::from_le_bytes(data.try_into().unwrap());
                (&*p.cast::<core::sync::atomic::AtomicU16>())
                    .store(val, core::sync::atomic::Ordering::Release)
            } else {
                core::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len())
            }
        }
        Ok(())
    }
}
struct Device {
    cfg: Config,
    stage: u64,
    pending: Option<Fill>,
    reads: u64,
    drained: bool,
}
impl Device {
    fn transfer(
        &self,
        owner: &mut Domain,
        loan: &Loan<4>,
        addr: u64,
        buf: &mut [u8],
    ) -> Result<(), i64> {
        // SAFETY: called only by the serialized VHE monitor.
        let (leaf, pa) = unsafe { self.cfg.resolve(owner.vm.info()[0], addr).unwrap() };
        loan.check(leaf, addr, buf.len() as u64, true)?;
        owner.transfer(addr, true, buf, &mut Page(leaf, pa))
    }
    fn read_block(&mut self, owner: &mut Domain, revoke: bool) {
        let cfg = self.cfg;
        let vm = owner.vm.info()[0];
        let mut loan = Loan::<4>::empty();
        loan.acquire(&owner.vm, 3, self.stage).unwrap();
        for (addr, n) in [(TARGET, 4096), (STATUS, 1), (USED, 12)] {
            loan.append(&owner.vm, addr, n, true, |gpa| {
                // SAFETY: all frames are stopped for this immutable walk.
                Ok(unsafe { cfg.resolve(vm, gpa) }.unwrap().0)
            })
            .unwrap();
        }
        self.reads += 1;
        let mut buf: [u8; 4096] = core::array::from_fn(|i| i as u8);
        let mut pos = 0;
        for n in [256, 992, 992, 992, 864] {
            self.transfer(owner, &loan, TARGET + pos as u64, &mut buf[pos..pos + n])
                .unwrap();
            pos += n;
            if revoke {
                // SAFETY: pause fences all CPUs and this is the sole
                // device. Withdraw before scrubbing and regranting.
                unsafe {
                    let (old, pa) = cfg.resolve(vm, GPA).unwrap();
                    assert!(loan.references(vm, old.map_id));
                    assert!(cfg.withdraw(&mut owner.vm, old.map_id).is_err());
                    owner.gate(3, ticks()).unwrap();
                    assert!(loan.revoke(vm, old.map_id));
                    cfg.withdraw(&mut owner.vm, old.map_id).unwrap();
                    core::ptr::write_bytes(pa as *mut u8, 0, 4096);
                    owner.gate(2, ticks()).unwrap();
                    let next = cfg.request(&mut owner.vm).unwrap();
                    assert_ne!(cfg.publish(&mut owner.vm, next).unwrap(), old.map_id);
                    assert!(cfg.publish(&mut owner.vm, self.pending.unwrap()).is_err());
                    assert_eq!(
                        self.transfer(owner, &loan, GPA, &mut buf[pos..pos + 992]),
                        Err(STALE)
                    );
                    assert_eq!(self.transfer(owner, &loan, USED, &mut [2, 0]), Err(STALE));
                    assert!(
                        core::slice::from_raw_parts(pa as *const u8, 4096)
                            .iter()
                            .all(|v| *v == 0)
                    );
                }
                break;
            }
        }
        if !revoke {
            assert_eq!(pos, 4096);
            self.transfer(owner, &loan, STATUS, &mut [0]).unwrap();
            self.transfer(
                owner,
                &loan,
                USED + 4,
                &mut ((4097u64 << 32) | 7).to_le_bytes(),
            )
            .unwrap();
            self.transfer(owner, &loan, USED, &mut 1u16.to_le_bytes())
                .unwrap();
        } else {
            assert_eq!(pos, 256)
        }
        loan.release(vm, 3, self.stage).unwrap();
    }
}
impl hypervisor::Monitor for Device {
    fn call(&mut self, w: &mut [u64; 16], owner: &mut Domain) -> Result<(), &'static str> {
        if w[0] == 3 {
            w[2] = 0;
            return Ok(());
        }
        assert_eq!((w[0], w[2], w[3]), (2, 0xa000000, 4));
        self.stage += 1;
        assert_eq!(w[4], self.stage);
        let cfg = self.cfg;
        // SAFETY: the monitor owns the stopped CPUs and their grants.
        unsafe {
            match self.stage {
                1 => {
                    assert_eq!(w[1], 0);
                    assert!(cfg.resolve(owner.vm.info()[0], GPA).is_err());
                    self.pending = Some(cfg.request(&mut owner.vm)?);
                }
                2 => {
                    assert_eq!(w[1], 1);
                    let leaf = cfg.resolve(owner.vm.info()[0], GPA)?.0;
                    assert_eq!(leaf.bytes, 4096);
                    assert_eq!(
                        cfg.publish(&mut owner.vm, self.pending.unwrap())?,
                        leaf.map_id
                    );
                    self.read_block(owner, false);
                }
                3 => self.read_block(owner, true),
                4 => assert_eq!(self.reads, 2),
                _ => panic!("guest failure"),
            }
        }
        Ok(())
    }
    fn retired(&mut self, r: &hypervisor::Report) {
        assert_eq!(
            (r.ipa_leaves, r.demand_creates, r.demand_joins),
            (766, 2, 1)
        );
        self.drained = true;
    }
}
pub fn run() -> ! {
    let cfg = Config {
        ram_pa: 0x50000000,
        ram_bytes: 0x20000000,
        ram_gpa: 0x40000000,
        entry: 0x40000000,
        tables_pa: 0x44100000,
        arg0: 0,
        arg1: 0,
        rx_bytes: 0,
        cpu_count: 2,
    };
    let mut space = Space::<8>::new(1);
    space.install(1, 1, 4, 1 << 19, true).unwrap();
    space.install(2, 2, 4, 1 << 17, true).unwrap();
    space.install(3, 3, 1, 0x211, true).unwrap();
    let mut lease = Lease::acquire(
        &mut space,
        Sources {
            authority: 1,
            cpu: 2,
            ram: 3,
            base: 0x44100000,
            len: 0x2bf00000,
            features: 0x809,
        },
        cfg.backing(),
    )
    .unwrap();
    let mut device = Device {
        cfg,
        stage: 0,
        pending: None,
        reads: 0,
        drained: false,
    };
    // SAFETY: the standalone machine has no other allocations in this grant.
    unsafe {
        let begin = core::ptr::addr_of!(race_payload);
        let bytes = core::ptr::addr_of!(race_end) as usize - begin as usize;
        assert!(bytes < 4096);
        core::ptr::copy_nonoverlapping(begin, cfg.ram_pa as *mut u8, bytes);
        ((cfg.ram_pa + STATUS - cfg.ram_gpa) as *mut u8).write(0xff);
        let stop = hypervisor::launch(cfg, &mut device, lease.consume(&space).unwrap()).unwrap();
        assert_eq!(stop, hypervisor::Stop::Shutdown)
    }
    assert!(device.drained && device.stage == 4);
    lease.release(&mut space).unwrap();
    let _ = writeln!(
        Uart,
        "VM1_RACE PASS gpa=46000f00 pieces=256,992,992,992,864 join=1 prefix=256 stale=denied reads=2 live=0"
    );
    quit()
}
