use super::*;

// SAFETY: The assembly receives a 16-byte aligned exclusive Frame from
// enter(). It only uses its own stack and the fixed offsets below.
global_asm!(include_str!("switch.S"));

unsafe extern "C" {
    fn glenda_vm1_enter(frame: *mut Frame, hcr: u64);
}

macro_rules! read{
    ($reg:literal)=>{{
        let v:u64;
        // SAFETY: Constant privileged register, reached only on an EL2 host.
        unsafe{asm!(".arch armv8.2-a",concat!("mrs {}, ",$reg),out(reg)v,options(nostack,nomem))};
        v
    }}
}
macro_rules! write{
    ($reg:literal,$v:expr)=>{{
        let v:u64=$v;
        // SAFETY: Only the exclusive VM1 owner writes the indicated registers.
        unsafe{asm!(".arch armv8.2-a",concat!("msr ",$reg,", {}"),in(reg)v,options(nostack))};
    }}
}

#[repr(C, align(16))]
#[derive(Default)]
pub(super) struct Frame {
    pub x: [u64; 31],
    pub pc: u64,
    pub pstate: u64,
    pub esr: u64,
    pub far: u64,
    pub hpfar: u64,
    pub vector: u64,
    sp0: u64,
    tls: u64,
    tls_ro: u64,
    fpcr: u64,
    fpsr: u64,
    reserved: [u64; 2],
    simd: [u128; 32],
    system: [u64; 24],
    pub lr: [u64; 16],
    vmcr: u64,
    ap0: u64,
    ap1: u64,
}
const _: () = assert!(
    core::mem::offset_of!(Frame, simd) == 352 && core::mem::offset_of!(Frame, vector) == 288
);

/// Optional telemetry for the isolated KHI task loop. This never selects
/// the running thread or grants access to guest addresses.
#[derive(Default)]
pub struct IrqSample {
    pub count: u64,
    pub min_pc: u64,
    pub max_pc: u64,
    pub sp_offset: u64,
    pub invalid: u64,
    pub neon: u64,
}

impl IrqSample {
    pub(super) fn observe(&mut self, f: &Frame, cfg: Config) {
        if f.x[15] != 0x4b48_4250 {
            return;
        }
        let pc = f.pc.wrapping_sub(cfg.entry);
        let sp = f.system[11].wrapping_sub(cfg.entry); // SP_EL1
        if self.count == 0 {
            self.min_pc = pc;
            self.sp_offset = sp;
        }
        self.min_pc = self.min_pc.min(pc);
        self.max_pc = self.max_pc.max(pc);
        let sum = f.x[19].wrapping_mul(3).wrapping_add(f.x[20]);
        if f.pstate & 15 != 5
            || pc >= cfg.rx_bytes
            || pc & 3 != 0
            || sp != self.sp_offset
            || sp & 15 != 0
            || sp >= cfg.ram_bytes
            || !matches!(sum, 0xc03141 | 0xc03144)
        {
            self.invalid += 1;
        }
        // Count every exact B-bank observation without exposing register
        // contents to the console or changing the resume decision.
        if f.fpsr == 2 && f.fpcr == 2 << 22
            && f.simd.iter().flat_map(|v| v.to_le_bytes()).enumerate()
                .all(|(i, b)| b == (i as u8 ^ 0x6a))
        {
            self.neon += 1;
        }
        self.count += 1;
    }
}

impl Frame {
    pub fn new(entry: u64, arg: u64) -> Self {
        let mut f = Self {
            pc: entry,
            pstate: 0x3c5,
            ..Self::default()
        };
        f.x[0] = arg;
        f.system[0] = 0x30d0_0800;
        f.system[13] = 3 << 20;
        f
    }

    pub fn due(&self, now: u64, epoch: u64) -> (bool, bool) {
        let s = &self.system;
        (
            s[19] & 3 == 1 && now.wrapping_sub(epoch) >= s[20],
            s[21] & 3 == 1 && now >= s[22],
        )
    }
}

macro_rules! context {
    ($action:ident,$frame:expr) => {
        $action!($frame, 0, "sctlr_el12");
        $action!($frame, 1, "ttbr0_el12");
        $action!($frame, 2, "ttbr1_el12");
        $action!($frame, 3, "tcr_el12");
        $action!($frame, 4, "mair_el12");
        $action!($frame, 5, "vbar_el12");
        $action!($frame, 6, "esr_el12");
        $action!($frame, 7, "far_el12");
        $action!($frame, 8, "elr_el12");
        $action!($frame, 9, "spsr_el12");
        $action!($frame, 11, "sp_el1");
        $action!($frame, 12, "tpidr_el1");
        $action!($frame, 13, "cpacr_el12");
        $action!($frame, 14, "cntkctl_el12");
        $action!($frame, 15, "contextidr_el12");
        $action!($frame, 16, "afsr0_el12");
        $action!($frame, 17, "afsr1_el12");
        $action!($frame, 18, "amair_el12");
        $action!($frame, 20, "cntv_cval_el02");
        $action!($frame, 22, "cntp_cval_el02");
        $action!($frame, 19, "cntv_ctl_el02");
        $action!($frame, 21, "cntp_ctl_el02");
    };
}
macro_rules! save {
    ($f:expr,$i:literal,$name:literal) => {
        $f.system[$i] = read!($name)
    };
}
macro_rules! restore {
    ($f:expr,$i:literal,$name:literal) => {
        write!($name, $f.system[$i])
    };
}
macro_rules! lists{
    ($action:ident,$frame:expr,$count:expr,$($i:literal),+)=>{
        $(if $i<$count {$action!($frame,$i);})+
    }
}
macro_rules! save_lr{
    ($f:expr,$i:literal)=>{{
        let v:u64;
        // SAFETY: The hardware-reported list size was checked first.
        unsafe{asm!(concat!("mrs {}, ich_lr",stringify!($i),"_el2"),out(reg)v,options(nostack))};
        $f.lr[$i]=v;
    }}
}
macro_rules! restore_lr{
    ($f:expr,$i:literal)=>{{
        // SAFETY: Only virtual sources from the owning VM populate these slots.
        unsafe{asm!(concat!("msr ich_lr",stringify!($i),"_el2, {}"),in(reg)$f.lr[$i],options(nostack))};
    }}
}

pub(super) struct Hardware {
    pub frequency: u64,
    pub lists: usize,
    control: u64,
    cptr: u64,
    offset: u64,
    timer: u64,
}

pub(super) fn invalidate() {
    // SAFETY: VMID 1 is reserved to this owner. Table writes and all guest
    // accesses are ordered before freeing or republishing the private pages.
    unsafe {
        asm!(
            "dsb ishst",
            "tlbi vmalls12e1is",
            "dsb ish",
            "isb",
            options(nostack)
        )
    };
}

impl Hardware {
    pub(super) fn probe() -> Result<(u64, usize, u64)> {
        if read!("CurrentEL") != 8 || read!("daif") & 0x3c0 != 0x3c0 {
            return Err("VM1 requires masked EL2");
        }
        let hcr = read!("hcr_el2");
        if hcr & (1 << 34 | 1 << 27) != (1 << 34 | 1 << 27)
            || read!("id_aa64mmfr1_el1") >> 8 & 15 == 0
            || read!("id_aa64pfr0_el1") >> 24 & 15 == 0
        {
            return Err("VM1 requires VHE and GICv3");
        }
        let mmfr = read!("id_aa64mmfr0_el1");
        if mmfr & 15 < 2 || mmfr >> 28 & 15 == 15 || mmfr >> 40 & 15 == 1 {
            return Err("VM1 stage 2 unavailable");
        }
        let frequency = read!("cntfrq_el0");
        let vtr = read!("ich_vtr_el2");
        let lists = (vtr & 31) as usize + 1;
        if !(1..=16).contains(&lists) || frequency == 0 {
            return Err("VM1 hardware capacity");
        }
        Ok((frequency, lists, hcr))
    }
    pub unsafe fn prepare(cfg: Config) -> Result<Self> {
        let (frequency, lists, hcr) = Self::probe()?;
        let gpa_end = cfg
            .ram_gpa
            .checked_add(cfg.ram_bytes)
            .ok_or("VM1 GPA overflow")?;
        let pa_end = cfg
            .ram_pa
            .checked_add(cfg.ram_bytes)
            .ok_or("VM1 PA overflow")?;
        let tables_end = cfg
            .tables_pa
            .checked_add(super::RESERVE_BYTES)
            .ok_or("VM1 tables overflow")?;
        if !(1..=8).contains(&cfg.cpu_count)
            || cfg.ram_bytes == 0
            || (cfg.ram_gpa | cfg.ram_pa | cfg.ram_bytes) & 0x1fffff != 0
            || cfg.tables_pa & 4095 != 0
            || gpa_end > 1 << 32
            || pa_end > 1 << 40
            || tables_end > 1 << 40
            || cfg.ram_gpa < 0x0a03_0000
            || !(cfg.ram_gpa..gpa_end).contains(&cfg.entry)
            || cfg.ram_gpa >> 30 != (gpa_end - 1) >> 30
            || (cfg.tables_pa < pa_end && tables_end > cfg.ram_pa)
        {
            return Err("VM1 invalid stage 2 layout");
        }
        let hw = Self {
            frequency,
            lists,
            control: hcr,
            cptr: read!("cptr_el2"),
            offset: read!("cntvoff_el2"),
            timer: read!("cnthctl_el2"),
        };
        // SAFETY: The caller reserved these consecutive table pages. The
        // 32-bit IPA range uses one L1 table and one L2 table for RAM.
        let table = unsafe { &mut *((super::super::DIRECT + cfg.tables_pa) as *mut [u64; 2048]) };
        table.fill(0);
        table[(cfg.ram_gpa >> 30) as usize] = (cfg.tables_pa + 4096) | 3;
        for off in (0..cfg.ram_bytes).step_by(1 << 21) {
            let slot = 512 + (((cfg.ram_gpa + off) >> 21) & 511) as usize;
            table[slot] = (cfg.ram_pa + off) | 0x7fd;
        }
        if cfg.arg1 != 0 {
            if cfg.ram_gpa != 0x4000_0000
                || cfg.ram_bytes != 0x2000_0000
                || cfg.rx_bytes == 0
                || cfg.rx_bytes & 4095 != 0
                || cfg.rx_bytes > 0x1fc0_0000
                || cfg.arg0 != 0x5fc0_0000
                || cfg.arg1 > 4096
            {
                return Err("KHI layout");
            }
            const XN: u64 = 1 << 54;
            for i in 0..254 {
                let off = (i as u64) << 21;
                table[512 + i] = if off >= cfg.rx_bytes {
                    (cfg.ram_pa + off) | XN | 0x7fd
                } else if off + 0x20_0000 <= cfg.rx_bytes {
                    (cfg.ram_pa + off) | 0x77d
                } else {
                    for j in 0..512 {
                        let offset = off + j as u64 * 4096;
                        table[1024 + j] = (cfg.ram_pa + offset)
                            | if offset < cfg.rx_bytes {
                                0x77f
                            } else {
                                XN | 0x7ff
                            };
                    }
                    (cfg.tables_pa + 8192) | 3
                };
            }
            table[512 + 254] = (cfg.tables_pa + 12288) | 3;
            table[512 + 255] = 0;
            for i in 0..6 {
                table[1536 + i] = (cfg.ram_pa + 0x1fc0_0000 + i as u64 * 4096)
                    | XN
                    | if matches!(i, 0 | 3 | 5) { 0x77f } else { 0x7ff };
            }
        } else if cfg.rx_bytes != 0 {
            return Err("VM1 unexpected RX extent");
        } else if cfg.lazy() {
            cfg.split(table);
        }
        // SAFETY: VMID 1 and the EL2 bank are exclusively reserved by launch.
        unsafe { asm!("dsb ish", "ic ialluis", "dsb ish", "isb", options(nostack)) };
        write!(
            "vtcr_el2",
            1 << 31 | 2 << 16 | 3 << 12 | 1 << 10 | 1 << 8 | 1 << 6 | 32
        );
        write!("vttbr_el2", 1 << 48 | cfg.tables_pa);
        write!("cptr_el2", 3 << 20);
        write!("cnthctl_el2", hw.timer | 3 << 10);
        write!("vpidr_el2", read!("midr_el1"));
        invalidate();
        Ok(hw)
    }

    /// Only expose the common AArch64 baseline. EL2, EL3, AArch32, PMU,
    /// authentication, SVE, SME and unsupported translation extensions
    /// must not be inferred from the physical CPU model.
    pub fn id_register(&self, esr: u64) -> Option<u64> {
        if esr & 0x0031_fc01 != 0x0030_0001 {
            return None;
        }
        let crm = esr >> 1 & 15;
        let op2 = esr >> 17 & 7;
        Some(match (crm, op2) {
            (4, 0) => 0x0100_0011,
            (5, 0) => 6,
            (6, 0) => read!("id_aa64isar0_el1") & 0x00ff_ffff,
            (7, 0) => 0x0f00_0002,
            (7, 1) => read!("id_aa64mmfr1_el1") & 0x00f0_0000,
            (1..=7, _) => 0,
            _ => return None,
        })
    }

    pub fn enter(&self, f: &mut Frame, id: u64, epoch: u64) -> Result<()> {
        write!("vmpidr_el2", 1 << 31 | id);
        write!("cntvoff_el2", epoch);
        context!(restore, f);
        write!("ich_vmcr_el2", f.vmcr);
        write!("ich_ap0r0_el2", f.ap0);
        write!("ich_ap1r0_el2", f.ap1);
        lists!(
            restore_lr, f, self.lists, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
        );
        write!("ich_hcr_el2", 1);
        // E2H, RW, TSC, TWE/TWI, inner-shareable broadcasts, AMO/IMO/FMO,
        // stage-2 walk checks and translations. EL1 cannot edit EL2 state.
        let hcr = 1 << 34
            | 1 << 31
            | 1 << 19
            | 1 << 18
            | 3 << 13
            | 1 << 10
            | 1 << 9
            | 7 << 3
            | 1 << 2
            | 1;
        // SAFETY: The private frame, stack and stage-2 root remain live
        // until the vector restores the VHE host and all callee saves.
        unsafe { glenda_vm1_enter(f, hcr) };
        write!("ich_hcr_el2", 0);
        lists!(
            save_lr, f, self.lists, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
        );
        f.vmcr = read!("ich_vmcr_el2");
        f.ap0 = read!("ich_ap0r0_el2");
        f.ap1 = read!("ich_ap1r0_el2");
        context!(save, f);
        write!("cntv_ctl_el02", 0);
        write!("cntp_ctl_el02", 0);
        write!("cntvoff_el2", self.offset);
        if f.vector > 1 {
            return Err("VM1 unexpected guest vector");
        }
        Ok(())
    }
}

impl Drop for Hardware {
    fn drop(&mut self) {
        invalidate();
        write!("vttbr_el2", 0);
        write!("cnthctl_el2", self.timer);
        write!("cntvoff_el2", self.offset);
        write!("hcr_el2", self.control);
        write!("cptr_el2", self.cptr);
        // SAFETY: All guest translations have been retired.
        unsafe { asm!("isb", options(nostack)) }
    }
}
