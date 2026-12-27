//! Polled early consoles. The caller supplies a validated descriptor and a
//! live mapping. Firmware selects the baud rate for memory-mapped UARTs.
#![no_std]
use glenda_boot_options::hardware::{Console, PL011, PORT_16550};
use spin::Once;

const POLLS: usize = 65536;

trait Bus {
    fn read(&self, offset: u64) -> u32;
    fn write(&self, offset: u64, value: u32);
}

struct Native {
    base: u64,
    console: Console,
}
impl Bus for Native {
    fn read(&self, offset: u64) -> u32 {
        let a = self.base + offset;
        // SAFETY: Port::install checks the layout. Its caller owns the mapped
        // registers for the lifetime of this private bus.
        unsafe {
            #[cfg(target_arch = "x86_64")]
            if self.console.kind == PORT_16550 {
                let byte: u8;
                core::arch::asm!("in al, dx",in("dx") a as u16,out("al")byte,options(nostack,preserves_flags));
                return byte.into();
            }
            if self.console.width == 4 {
                (a as *const u32).read_volatile()
            } else {
                (a as *const u8).read_volatile().into()
            }
        }
    }
    fn write(&self, offset: u64, value: u32) {
        let a = self.base + offset;
        // SAFETY: Same register ownership and width checks as read.
        unsafe {
            #[cfg(target_arch = "x86_64")]
            if self.console.kind == PORT_16550 {
                core::arch::asm!("out dx, al",in("dx")a as u16,in("al")value as u8,options(nostack,preserves_flags));
                return;
            }
            if self.console.width == 4 {
                (a as *mut u32).write_volatile(value)
            } else {
                (a as *mut u8).write_volatile(value as u8)
            }
        }
    }
}

struct Driver<B> {
    bus: B,
    config: Console,
}
impl<B: Bus> Driver<B> {
    fn init(&self) {
        let b = &self.bus;
        if self.config.kind == PL011 {
            // Keep firmware clock, line control and FIFO settings. Enable UART, RX and TX.
            b.write(0x38, 0);
            b.write(0x30, b.read(0x30) | 0x301);
        } else {
            let stride = 1 << self.config.shift;
            // Set 8N1 and clear DLAB before accessing IER.
            b.write(3 * stride, 3);
            b.write(stride, 0);
            if self.config.kind == PORT_16550 {
                // Legacy PC port profile, 1.8432 MHz and divisor one.
                b.write(3, 0x83);
                b.write(0, 1);
                b.write(1, 0);
                b.write(3, 3);
                b.write(2, 1);
                b.write(4, 3);
            }
        }
    }
    fn ready(&self, tx: bool) -> bool {
        if self.config.kind == PL011 {
            self.bus.read(0x18) & if tx { 32 } else { 16 } == 0
        } else {
            self.bus.read(5 << self.config.shift) & if tx { 32 } else { 1 } != 0
        }
    }
    fn put(&self, byte: u8) -> bool {
        for _ in 0..POLLS {
            if self.ready(true) {
                self.bus.write(0, byte.into());
                return true;
            }
            core::hint::spin_loop()
        }
        false
    }
    fn get(&self) -> Option<u8> {
        self.ready(false).then(|| self.bus.read(0) as u8)
    }
}

#[derive(Default)]
pub struct Port(Once<Driver<Native>>);
impl Port {
    pub const fn new() -> Self {
        Self(Once::new())
    }
    /// # Safety
    /// The caller must reserve this device for polling. For MMIO, base must be
    /// the live virtual address of register zero in all roots using this port.
    /// For I/O ports the caller must have I/O privilege and own the port range.
    pub unsafe fn install(&self, c: Console, base: u64) -> Result<(), &'static str> {
        c.check()?;
        if c.kind == PORT_16550 {
            if !cfg!(target_arch = "x86_64") || base != c.address {
                return Err("unsupported serial port");
            }
        } else if base == 0 || base % 4096 != c.address % 4096 {
            return Err("invalid serial mapping");
        }
        let active = self.0.call_once(|| {
            let d = Driver {
                bus: Native { base, console: c },
                config: c,
            };
            d.init();
            d
        });
        if active.config != c || active.bus.base != base {
            return Err("serial port already installed");
        }
        Ok(())
    }
    pub fn put(&self, byte: u8) -> bool {
        self.0.get().is_some_and(|p| p.put(byte))
    }
    pub fn get(&self) -> Option<u8> {
        self.0.get()?.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use glenda_boot_options::hardware::UART_16550;

    struct Mock {
        registers: [Cell<u32>; 64],
        reads: Cell<usize>,
        writes: Cell<usize>,
    }

    impl Default for Mock {
        fn default() -> Self {
            Self {
                registers: core::array::from_fn(|_| Cell::new(0)),
                reads: Cell::new(0),
                writes: Cell::new(0),
            }
        }
    }
    impl Bus for Mock {
        fn read(&self, offset: u64) -> u32 {
            self.reads.set(self.reads.get() + 1);
            self.registers[offset as usize].get()
        }
        fn write(&self, offset: u64, value: u32) {
            self.writes.set(self.writes.get() + 1);
            self.registers[offset as usize].set(value)
        }
    }
    fn mock(kind: u8, width: u8, shift: u8) -> Driver<Mock> {
        let config = Console {
            kind,
            width,
            shift,
            address: 0x2f8,
        };
        config.check().unwrap();
        Driver {
            config,
            bus: Mock::default(),
        }
    }
    #[test]
    fn ns16550_variants() {
        for (kind, width, shift) in [(PORT_16550, 1, 0), (UART_16550, 1, 0), (UART_16550, 4, 2)] {
            let d = mock(kind, width, shift);
            d.init();
            assert_eq!(d.bus.read(3 << shift), 3);
            assert_eq!(d.bus.read(1 << shift), 0);
            assert_eq!(d.bus.read(0), u32::from(kind == PORT_16550));
            assert_eq!(d.get(), None);
            d.bus.write(5 << shift, 0x21);
            assert!(d.put(0xa5));
            assert_eq!(d.get(), Some(0xa5));
        }
    }
    #[test]
    fn pl011_flags_and_data() {
        let d = mock(PL011, 4, 0);
        d.bus.write(0x30, 0x80);
        d.init();
        assert_eq!(d.bus.read(0x30), 0x381);
        d.bus.write(0x18, 16);
        assert_eq!(d.get(), None);
        assert!(d.put(42));
        d.bus.write(0x18, 0);
        assert_eq!(d.get(), Some(42));
    }
    #[test]
    fn bounded_transmit() {
        for d in [mock(PL011, 4, 0), mock(UART_16550, 1, 0)] {
            d.bus.write(0x18, 32);
            assert!(!d.put(42));
            assert_eq!(d.bus.reads.get(), POLLS);
            assert_eq!(d.bus.writes.get(), 1);
        }
    }
    #[test]
    fn uninstalled_is_quiet() {
        let p = Port::new();
        assert!(!p.put(1));
        assert_eq!(p.get(), None);
    }
}
