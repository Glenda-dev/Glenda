//! Built only by tests/platform/vtd/run.py. This is a single boot owner,
//! not a kind-5 capability provider. No untrusted module executes.
use crate::{machine::ticks, platform::log};
use core::arch::x86_64::{__cpuid, _mm_clflush, _mm_mfence};
use glenda_core::boot::{BootInfo, IMAGE, MMIO};
type Result<T> = core::result::Result<T, &'static str>;
const REG: u64 = 0xffff_ffff_f110_0000;
const CFG: u64 = REG + 4096;
const EDU: u64 = CFG + 4096;
const PAGE: u64 = 4096;
const COUNT: u64 = 256;
const PRESENT: u64 = 1 << 63;
const TE: u32 = 1 << 31;
const SRTP: u32 = 1 << 30;
const PAGES: u64 = 11;
#[repr(C, align(4096))]
struct Pinned([u8; (PAGES * PAGE) as usize]);
static mut MEMORY: Pinned = Pinned([0; (PAGES * PAGE) as usize]);

fn read<T: Copy>(address: u64) -> T {
    // SAFETY: All addresses are naturally aligned registers of the three
    // verified MMIO pages or words of the exclusive static test allocation.
    unsafe { (address as *const T).read_volatile() }
}
fn write<T: Copy>(address: u64, v: T) {
    // SAFETY: Same bounds as read(). DMA pages are changed only while owned.
    unsafe { (address as *mut T).write_volatile(v) }
}
fn flush(start: u64, bytes: u64) {
    // SAFETY: No device register is passed here. The tested CPU has 64-byte
    // CLFLUSH. Flush both table pages and payload because ECAP.C can be zero.
    unsafe {
        _mm_mfence();
        for off in (0..bytes).step_by(64) {
            _mm_clflush((start + off) as *const u8);
        }
        _mm_mfence();
    }
}
fn require(ok: bool, err: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(err) }
}
fn wait(hz: u64, ready: impl Fn() -> bool) -> Result<()> {
    let start = ticks();
    while !ready() {
        require(ticks().wrapping_sub(start) < hz * 2, "VT-d timeout")?;
        core::hint::spin_loop();
    }
    Ok(())
}

struct Host {
    hz: u64,
    sid: u64,
    va: u64,
    pa: u64,
    fault: u64,
    tlb: u64,
    iova: u64,
}
impl Host {
    fn discover(boot: &BootInfo<'_>) -> Result<Option<Self>> {
        let cpu = __cpuid(0x40000000);
        let leaf = __cpuid(1);
        require(
            [cpu.ebx, cpu.ecx, cpu.edx] == [0x54474354, 0x43544743, 0x47435447]
                && leaf.edx & (1 << 19) != 0
                && leaf.ebx >> 8 & 255 == 8
                && boot.cpu_count() == 1
                && (1..=u64::MAX / 2).contains(&boot.clock_hz()),
            "not single-CPU TCG",
        )?;
        let page = |va| {
            boot.memory()
                .find(|m| {
                    m.va == va && m.kind == MMIO && m.attr == 2 && m.flags == 3 && m.bytes == PAGE
                })
                .map(|m| m.pa)
        };
        let (Some(base), Some(cfg), Some(bar)) = (page(REG), page(CFG), page(EDU)) else {
            return Ok(None);
        };
        let sid = (cfg >> 12) & 255;
        require(
            base == 0xfed9_0000
                && sid > 0
                && sid < 248
                && sid & 7 == 0
                && read::<u32>(CFG) == 0x11e81234
                && u64::from(read::<u32>(CFG + 16)) == bar
                && read::<u16>(CFG + 4) & 7 == 0,
            "EDU identity or ownership",
        )?;
        let cap = read::<u64>(REG + 8);
        let ecap = read::<u64>(REG + 16);
        let tlb = (ecap >> 8 & 1023) * 16 + 8;
        let fault = (cap >> 24 & 1023) * 16;
        require(
            cap >> 16 & 63 == 38
                && cap & 0x1f00 == 0x200
                && cap >> 54 & 3 == 3
                && cap >> 40 & 255 == 0
                && cap & 0x90 == 0
                && ecap & 0xc == 0
                && tlb == 0xf8
                && fault == 0x220
                && read::<u32>(REG + 28) == 0
                && read::<u32>(REG + 0x34) == 0
                && read::<u32>(REG + 0x38) & TE != 0,
            "unsupported VT-d register capabilities",
        )?;
        let va = (&raw mut MEMORY) as u64;
        let bytes = PAGES * PAGE;
        let map = boot
            .memory()
            .find(|m| m.kind == IMAGE && m.flags == 3 && m.va <= va && va + bytes <= m.va + m.bytes)
            .ok_or("pinned DMA allocation")?;
        let pa = map.pa + (va - map.va);
        require(
            pa % PAGE == 0 && pa + bytes <= 1 << 32 && pa + bytes <= 1u64 << boot.pa_bits(),
            "EDU and physical address width",
        )?;
        // Even the numerical IOVAs are physical addresses of private canary
        // pages in this test. Select two in a single 2 MiB directory slot.
        let iova = pa
            + if (pa + 5 * PAGE) >> 21 == (pa + 6 * PAGE) >> 21 {
                5 * PAGE
            } else {
                6 * PAGE
            };
        log(format_args!(
            "VTD discovery sid={sid} base={base:#x} cap={cap:#x} ecap={ecap:#x} aw=39 mask=32 iova={iova:#x}"
        ));
        Ok(Some(Self {
            hz: boot.clock_hz(),
            sid,
            va,
            pa,
            fault: REG + fault,
            tlb: REG + tlb,
            iova,
        }))
    }
    fn pci(&self, command: u16) -> Result<()> {
        write(CFG + 4, command);
        require(read::<u16>(CFG + 4) == command, "PCI command readback")
    }
    fn invalidate(&self) -> Result<()> {
        // Register-based global context invalidation followed by a global
        // IOTLB invalidation with read and write drain. Check actual scope.
        write(REG + 0x28, PRESENT | 1 << 61);
        wait(self.hz, || read::<u64>(REG + 0x28) & PRESENT == 0)?;
        require(
            read::<u64>(REG + 0x28) >> 59 & 3 == 1,
            "context invalidation",
        )?;
        write(self.tlb, PRESENT | 1 << 60 | 3 << 48);
        wait(self.hz, || read::<u64>(self.tlb) & PRESENT == 0)?;
        require(read::<u64>(self.tlb) >> 57 & 3 == 1, "IOTLB invalidation")
    }
    fn enable(&self) -> Result<()> {
        self.pci(0x402)?;
        let id = read::<u32>(EDU);
        require(
            id & 0xffff == 0xed && read::<u64>(EDU + 0x98) & 1 == 0 && read::<u32>(EDU + 0x24) == 0,
            "EDU idle",
        )?;
        // Pinned pages 0..4 are the root, context, PDPT, PD and PT.
        // Root[0] addresses a context table with no present entries.
        write(self.va, self.pa + PAGE | 1);
        flush(self.va, 5 * PAGE);
        write(REG + 0x20, self.pa);
        write(REG + 0x18, SRTP);
        wait(self.hz, || read::<u32>(REG + 28) & SRTP != 0)?;
        require(read::<u64>(REG + 0x20) == self.pa, "root pointer")?;
        self.invalidate()?;
        write(REG + 0x18, TE);
        wait(self.hz, || read::<u32>(REG + 28) & TE != 0)?;
        log(format_args!("VTD enabled context=absent bme=0"));
        Ok(())
    }
    fn context(&self) -> u64 {
        self.va + PAGE + self.sid * 16
    }
    fn attach(&self, index: u64, access: u64) -> Result<()> {
        require(
            read::<u16>(CFG + 4) == 0x402
                && read::<u64>(self.context()) == 0
                && matches!((index, access), (8, 1) | (9, 3) | (10, 3)),
            "attach requires idle EDU",
        )?;
        for (level, shift) in [(2, 30), (3, 21), (4, 12)] {
            let i = (self.iova >> shift) & 511;
            let entry = if level == 4 {
                self.pa + index * PAGE | access
            } else {
                self.pa + (level + 1) * PAGE | 3
            };
            write(self.va + level * PAGE + 8 * i, entry);
        }
        flush(self.va + 2 * PAGE, 3 * PAGE);
        write(self.context() + 8, 0x101u64); // DID 1, AW 1 (39 bits).
        write(self.context(), self.pa + 2 * PAGE | 1);
        flush(self.va + PAGE, PAGE);
        self.invalidate()
    }
    fn detach(&self) -> Result<()> {
        require(
            read::<u16>(CFG + 4) == 0x402 && read::<u64>(EDU + 0x98) & 1 == 0,
            "detach while active",
        )?;
        write(self.context(), 0u64);
        flush(self.va + PAGE, PAGE);
        self.invalidate()?;
        write(self.va + 4 * PAGE + 8 * ((self.iova >> 12) & 511), 0u64);
        flush(self.va + 4 * PAGE, PAGE);
        Ok(())
    }
    fn transfer(&self, slot: u64, to_ram: bool, expected: u8) -> Result<()> {
        require(
            slot <= 1
                && read::<u32>(REG + 0x34) == 0
                && read::<u32>(REG + 28) & TE != 0
                && read::<u64>(EDU + 0x98) & 1 == 0,
            "not ready for EDU",
        )?;
        let addr = self.iova + slot * PAGE;
        let (source, destination) = if to_ram {
            (0x40000, addr)
        } else {
            (addr, 0x40000)
        };
        self.pci(0x406)?;
        write(EDU + 0x80, source);
        write(EDU + 0x88, destination);
        write(EDU + 0x90, COUNT);
        write(EDU + 0x98, if to_ram { 3u64 } else { 1u64 });
        let done = wait(self.hz, || read::<u64>(EDU + 0x98) & 1 == 0);
        self.pci(0x402)?;
        done?;
        let status = read::<u32>(REG + 0x34);
        if expected == 0 {
            return require(status == 0, "unexpected VT-d fault");
        }
        let info = read::<u64>(self.fault);
        let record = read::<u64>(self.fault + 8);
        let sid = record & 0xffff;
        let reason = record >> 32 & 255;
        let read_fault = record >> 62 & 1;
        log(format_args!(
            "VTD fault sid={sid} iova={info:#x} read={read_fault} reason={reason} status={status:#x}"
        ));
        require(
            status == 2
                && record & PRESENT != 0
                && sid == self.sid
                && info == addr
                && read_fault == u64::from(!to_ram)
                && reason == u64::from(expected),
            "unexpected fault record",
        )?;
        write(self.fault + 12, 1u32 << 31);
        require(
            read::<u32>(REG + 0x34) == 0 && read::<u64>(self.fault + 8) & PRESENT == 0,
            "fault acknowledgment",
        )
    }
    fn pattern(&self, index: u64, seed: u64, check: bool) -> Result<()> {
        let page = self.va + index * PAGE;
        if check {
            flush(page, PAGE);
        }
        for off in (0..PAGE).step_by(8) {
            let want = if off < COUNT { seed ^ off } else { index ^ off };
            if check {
                require(read::<u64>(page + off) == want, "DMA buffer contents")?;
            } else {
                write(page + off, want);
            }
        }
        if !check {
            flush(page, PAGE);
        }
        Ok(())
    }
    fn exercise(&self) -> Result<()> {
        for i in 5..PAGES {
            self.pattern(i, i, false)?;
        }
        self.enable()?;
        self.transfer(0, true, 2)?;
        for (round, dest) in [(1, 9), (2, 10)] {
            let seed = 0x8976543210000000 + round;
            self.pattern(8, seed, false)?;
            self.attach(8, 1)?;
            self.transfer(0, true, 5)?;
            self.transfer(1, true, 5)?;
            // This adjacent IOVA has no leaf in the live context.
            self.transfer(1, false, 6)?;
            self.transfer(0, false, 0)?;
            self.detach()?;
            self.pattern(8, seed, true)?;
            self.attach(dest, 3)?;
            self.transfer(0, true, 0)?;
            self.detach()?;
            self.pattern(dest, seed, true)?;
            self.pattern(dest, dest, false)?;
            self.transfer(0, true, 2)?;
            for i in [5, 6, 7, 9, 10] {
                self.pattern(i, i, true)?;
            }
            log(format_args!(
                "VTD round={round} bytes={COUNT} page={dest} guard=clean detached=1"
            ));
        }
        self.pci(0x400)?;
        require(
            read::<u32>(REG + 28) & TE != 0
                && read::<u64>(self.context()) == 0
                && read::<u32>(REG + 0x34) == 0,
            "final DMA state",
        )?;
        log(format_args!(
            "VTD PASS sid={} rounds=2 faults=9 bme=0 te=1 kind5=0",
            self.sid
        ));
        Ok(())
    }
}
pub fn run(boot: &BootInfo<'_>) -> Result<()> {
    let Some(host) = Host::discover(boot)? else {
        log(format_args!("VTD unsupported"));
        return Ok(());
    };
    host.exercise()
}
