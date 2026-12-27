//! Exclusive LoongArch EXTIOI lines. IPMAP applies to a 32-source bank,
//! COREMAP maps each individual source. The PCI owner serializes changes.
type Result<T> = core::result::Result<T, &'static str>;
const IPMAP: u32 = 0x14c0;
const ENABLE: u32 = 0x1600;
const COREISR: u32 = 0x1800;
const COREMAP: u32 = 0x1c00;

pub trait Registers {
    fn read(&self, reg: u32) -> u32;
    fn write(&self, reg: u32, value: u32);
}
#[derive(Clone, Copy, Debug)]
pub struct Source {
    pub vector: u8,
    pub cascade: u8,
    cpu: u8,
}
impl Source {
    pub fn select(
        r: &impl Registers,
        first: u16,
        count: u16,
        cascade: u8,
        cpu: u64,
    ) -> Result<Self> {
        let end = first.checked_add(count).ok_or("EXTIOI range overflow")?;
        if first < 32 || end > 256 || cpu >= 4 || !(2..=5).contains(&cascade) {
            return Err("EXTIOI topology");
        }
        // An idle bank is needed to edit IPMAP. Give each physical target a
        // distinct message so a previous target cannot consume this CPU's IRQ.
        let vector = (first..end)
            .filter(|i| r.read(ENABLE + u32::from(*i / 32) * 4) == 0)
            .nth(cpu as usize)
            .ok_or("EXTIOI source unavailable")? as u8;
        Ok(Self {
            vector,
            cascade,
            cpu: cpu as u8,
        })
    }
    fn bank(self) -> u32 {
        u32::from(self.vector / 32) * 4
    }
    fn mask(self) -> u32 {
        1 << (self.vector % 32)
    }
    pub fn pending(self, r: &impl Registers) -> bool {
        r.read(COREISR + self.bank()) & self.mask() != 0
    }
    pub fn ack(self, r: &impl Registers) -> Result<()> {
        if !self.pending(r) {
            return Err("missing EXTIOI owner");
        }
        r.write(COREISR + self.bank(), self.mask());
        if self.pending(r) {
            return Err("EXTIOI still pending");
        }
        Ok(())
    }
    pub fn bind(self, r: &impl Registers) -> Result<Line> {
        let enable = ENABLE + self.bank();
        if r.read(enable) != 0 || r.read(COREISR + self.bank()) != 0 {
            return Err("EXTIOI bank busy");
        }
        let ip = IPMAP + (self.bank() / 16) * 4;
        let core = COREMAP + u32::from(self.vector & !3);
        let old_ip = r.read(ip);
        let old_core = r.read(core);
        let line = Line {
            source: self,
            ip,
            core,
            old_ip,
            old_core,
        };
        let field = |v: u32, n: u8, value: u32| {
            let shift = 8 * (n % 4);
            (v & !(255 << shift)) | (value << shift)
        };
        set(
            r,
            ip,
            field(old_ip, self.vector / 32, 1 << (self.cascade - 2)),
        )?;
        set(r, core, field(old_core, self.vector, 1 << self.cpu))?;
        set(r, enable, self.mask())?;
        // QEMU PCH-MSI can replay the upstream latch on unmask. The PCI
        // function is still masked here and no descriptor has been submitted.
        if self.pending(r) {
            self.ack(r)?;
        }
        if r.read(COREISR + self.bank()) != 0 {
            return Err("EXTIOI stale source");
        }
        Ok(line)
    }
}
fn set(r: &impl Registers, reg: u32, v: u32) -> Result<()> {
    r.write(reg, v);
    if r.read(reg) != v {
        return Err("EXTIOI register readback");
    }
    Ok(())
}
pub struct Line {
    source: Source,
    ip: u32,
    core: u32,
    old_ip: u32,
    old_core: u32,
}
impl Line {
    pub fn drain(self, r: &impl Registers) -> Result<()> {
        let b = self.source.bank();
        if r.read(ENABLE + b) != self.source.mask() || r.read(COREISR + b) != 0 {
            return Err("EXTIOI retirement busy");
        }
        set(r, ENABLE + b, 0)?;
        set(r, self.core, self.old_core)?;
        set(r, self.ip, self.old_ip)?;
        if r.read(COREISR + b) != 0 {
            return Err("EXTIOI residual interrupt");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    #[derive(Default)]
    struct Model {
        enabled: Cell<u32>,
        isr: Cell<u32>,
        ip: Cell<u32>,
        core: Cell<u32>,
        stuck: Cell<bool>,
    }
    impl Registers for Model {
        fn read(&self, reg: u32) -> u32 {
            match reg {
                0x160c => self.enabled.get(),
                0x180c => self.isr.get(),
                0x14c0 => self.ip.get(),
                0x1c60 => self.core.get(),
                _ => panic!(),
            }
        }
        fn write(&self, reg: u32, value: u32) {
            match reg {
                0x160c => {
                    self.enabled.set(value);
                    self.isr.set(value)
                }
                0x180c => {
                    if !self.stuck.get() {
                        self.isr.set(self.isr.get() & !value)
                    }
                }
                0x14c0 => self.ip.set(value),
                0x1c60 => self.core.set(value),
                _ => panic!(),
            }
        }
    }
    #[test]
    fn stale_latch_and_restore() {
        let r = Model::default();
        r.ip.set(0x223344);
        r.core.set(0x01010101);
        let s = Source::select(&r, 96, 4, 4, 2).unwrap();
        assert_eq!(s.vector, 98);
        let line = s.bind(&r).unwrap();
        assert_eq!(r.ip.get(), 0x04223344);
        assert_eq!(r.core.get(), 0x01040101);
        assert!(!s.pending(&r));
        assert!(s.ack(&r).is_err());
        r.isr.set(4);
        s.ack(&r).unwrap();
        line.drain(&r).unwrap();
        assert_eq!(r.ip.get(), 0x223344);
        assert_eq!(r.core.get(), 0x01010101);
        r.stuck.set(true);
        assert!(s.bind(&r).is_err());
    }
    #[test]
    fn no_shared_bank_or_unreachable_target() {
        let r = Model::default();
        for (first, count, pin, id) in [(96, 1, 3, 2), (96, 4, 3, 4), (96, 4, 6, 0), (254, 3, 3, 0)]
        {
            assert!(Source::select(&r, first, count, pin, id).is_err());
        }
        let s = Source::select(&r, 96, 4, 4, 0).unwrap();
        r.enabled.set(8);
        assert!(s.bind(&r).is_err());
        assert!(Source::select(&r, 96, 4, 4, 0).is_err());
    }
}
