//! Only the native cluster controller can drive the embedded Linux scheduler.
use super::super::*;

pub(in super::super) fn reserve(
    boot: &'static BootInfo<'static>,
    root: Root<'static>,
    ram: &mut Ram,
    tables: &mut Tables,
) -> Result<()> {
    if root
        .get(glenda_module::assembly::fabric::WORKER_TEXT)
        .is_err()
    {
        return Ok(());
    }
    crate::resident::embedded::reserve(boot, root, ram, tables)
}

pub(super) fn command(app: &Process, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    if !app.go_runtime || app.root.get(b"etc/glenda/services") != Ok(b"cluster-v1\n") {
        return errno(13);
    }
    let mut packet = [0u64; 176];
    if op == 0x231 {
        if b != 1408 || c > 1 || d != 0 {
            return errno(22);
        }
        if c == 1 && !copy_user(1, false, a, packet.as_mut_ptr() as u64, b) {
            return errno(14);
        }
    } else if a | b | c | d != 0 {
        return errno(22);
    }
    let result = crate::resident::embedded::dispatch(op, &mut packet, c == 1);
    machine::publish_user(process::root());
    if machine::arm_timer(machine::ticks() + app.boot.clock_hz() / 100).is_err() {
        return errno(5);
    }
    match result {
        Ok(1 | 3 | 4) if !copy_user(1, true, a, packet.as_ptr() as u64, b) => errno(14),
        Ok(event) => event,
        Err(e) => {
            crate::platform::log(format_args!("GLENDA:LINUX error {e}"));
            errno(5)
        }
    }
}
