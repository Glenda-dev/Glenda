//! The kernel never borrows the loader's identity mapping.
use glenda_boot_options::hardware::{Console, PORT_16550};
use glenda_serial::Port;
static PORT: Port = Port::new();

pub(crate) fn install(console: Console) -> Result<(), &'static str> {
    let base = if console.kind == PORT_16550 {
        console.address
    } else {
        crate::platform::UART + (console.address & 4095)
    };
    // SAFETY: The boot CPU installs the verified private diagnostic device
    // after checking the UART alias. All subsequent roots retain that alias.
    unsafe { PORT.install(console, base) }
}

pub(crate) fn put(byte: u8) {
    let _ = PORT.put(byte);
}

pub(crate) fn get() -> Option<u8> {
    PORT.get()
}
