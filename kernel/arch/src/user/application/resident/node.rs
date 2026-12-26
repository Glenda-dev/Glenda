//! Native node services borrow a private virtio DMA extent. Only the
//! authenticated first image may configure or access this endpoint.
use super::super::copy_user;
use super::*;

const QUEUE: u64 = 0xffff_ffff_e100_1000;
const CONTROL: u64 = QUEUE + 2 * PAGE;
const BYTES: u64 = 256 << 20;
const SUBNET: u64 = 0x0a410000;
pub(super) struct Devices {
    id: u64,
    block: Service,
    dma: u64,
}

impl Devices {
    pub(super) fn start(
        boot: &BootInfo<'_>,
        root: Root<'_>,
        block: Service,
        ram: &mut Ram,
        t: &mut Tables,
    ) -> Result<Self, &'static str> {
        let id = match root.get(b"etc/glenda/node")? {
            &[id @ 1..=3] => u64::from(id),
            _ => return Err("native node identity"),
        };
        let pci = matches!(machine::MACHINE, 62 | 258);
        let regs = if pci {
            0xffff_ffff_e1c0_0000
        } else {
            QUEUE - PAGE
        };
        let len = if pci { 4 * PAGE } else { PAGE };
        if !boot.memory().any(|r| {
            r.kind == MMIO && r.va == regs && r.bytes == len && r.attr == 2 && r.flags == 3
        }) {
            return Err("control disk transport grant");
        }
        let queue = ram.take(PAGE, PAGE)?;
        let control = ram.take(PAGE, PAGE)?;
        let dma = ram.reserve(BYTES, crate::paging::BIG)?;
        t.map(t.root, QUEUE, queue, PAGE, 3, 0)?;
        t.map(t.root, CONTROL, control, PAGE, 3, 0)?;
        machine::activate(t.root, t.low);
        // SAFETY: These two private pages have been freshly zeroed and
        // are handed only to this driver for the duration of the node.
        unsafe {
            let p = CONTROL as *mut u64;
            p.write(dma);
            p.add(1).write(BYTES);
            p.add(3).write(boot.clock_hz());
        }
        let capacity = block.invoke(3, queue);
        if capacity != BYTES {
            log(format_args!("cluster disk returned {}", capacity as i64));
            return Err("cluster requires a private 256 MiB disk");
        }
        log(format_args!(
            "GLENDA:NODE id={id} transport=virtio-blk bytes={capacity}"
        ));
        Ok(Self { id, block, dma })
    }

    fn io(&self, op: u64, offset: u64, addr: u64, n: u64) -> u64 {
        if op == 6 {
            return if offset | addr | n == 0 {
                self.block.invoke(6, 0)
            } else {
                error(22)
            };
        }
        if n == 0 || n > LIMIT || (offset | n) % 512 != 0 || offset > BYTES - n {
            return error(22);
        }
        let dst = machine::DIRECT + self.dma + offset;
        if op == 5 && !copy_user(1, false, addr, dst, n) {
            return error(14);
        }
        // SAFETY: The driver is stopped and no other request may touch
        // this control word before invoke returns. Failed reads are never
        // copied out, and the driver quarantines any uncertain completion.
        unsafe {
            (CONTROL as *mut u64).add(2).write(n);
        }
        let result = self.block.invoke(op, offset);
        if (result as i64) < 0 {
            return result;
        }
        if result != n {
            return error(5);
        }
        if op == 4 && !copy_user(1, true, addr, dst, n) {
            return error(14);
        }
        n
    }
}

pub(in super::super) fn platform(op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let Some(bank) = BANK.get() else {
        return error(38);
    };
    let Some(node) = bank.node.as_ref() else {
        return error(13);
    };
    if bank.owner.load(Relaxed) != 0 {
        return error(35);
    }
    match op {
        4 if a | b | c | d == 0 => node.id,
        5 if c | d == 0 && b <= 1 << 20 => {
            let Ok(input) = bank.root.get(b"etc/glenda/node.json") else {
                return error(2);
            };
            let n = input.len() as u64;
            if a | b == 0 {
                return n;
            }
            if n > b {
                return error(90);
            }
            if !copy_user(1, true, a, input.as_ptr() as u64, n) {
                return error(14);
            }
            n
        }
        6 if a | b | c | d == 0 => match crate::startup::fabric::rnic(node.id) {
            Ok(_) => super::super::RNIC,
            Err(_) => error(19),
        },
        0x204..=0x206 if d == 0 => node.io(op - 0x200, a, b, c),
        0x101..=0x112 => {
            let cmd = op - 0x100;
            let local = SUBNET + node.id;
            if cmd == 15 {
                if a | b | c | d != 0 {
                    return error(22);
                }
                return bank.forward(0, 15, cmd, [local, 24, 0, 0]);
            }
            if matches!(cmd, 5 | 6) {
                if b == 0 || b > 65536 || d != 0 {
                    return error(22);
                }
                if cmd == 5 && !copy_user(1, false, c, bank.loan, b) {
                    return error(14);
                }
                let n = bank.forward(0, 15, cmd, [a, b, 0, 0]);
                if (n as i64) < 0 {
                    return n;
                }
                if n > b {
                    return error(5);
                }
                if cmd == 6 && !copy_user(1, true, c, bank.loan, n) {
                    return error(14);
                }
                return n;
            }
            match cmd {
                1 if a != 1 => return error(13),
                3 | 4 => {
                    let ip = b >> 16;
                    let port = b & 65535;
                    let portal = (16001..=16032).contains(&port);
                    if cmd == 3 && (ip != local || !portal && !(node.id == 3 && port == 8080))
                        || cmd == 4
                            && (!portal || !(SUBNET + 1..=SUBNET + 3).contains(&ip) || ip == local)
                    {
                        return error(13);
                    }
                }
                11 if bank.forward(0, 15, 8, [a, 0, 0, 0]) >> 16 != local => return error(13),
                _ => (),
            }
            bank.forward(0, 15, cmd, [a, b, c, d])
        }
        _ => error(22),
    }
}
