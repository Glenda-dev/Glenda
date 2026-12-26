//! Native Unix services borrow a single data window for the duration of a
//! synchronous request. No user pointers or process ABI enter the peer gate.
use crate::{
    machine,
    paging::{PAGE, Tables},
    platform::log,
    startup::{Ram, Service},
};
use core::{
    ptr,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};
use glenda_core::{
    boot::{BootInfo, MMIO},
    clock::ClockScale,
};
use glenda_module::{Approval, product::Root};
use spin::Once;
mod handover;
pub(super) use handover::{handover, poll_bound};
mod node;
mod wait;
pub(super) use node::platform;
pub(super) use wait::{
    bind, blocked, delivery, exec, exit, fork, interrupt, poll, retire, returning, thread,
};

const M: u64 = 1 << 20;
const LIMIT: u64 = 4 * M;
// Sorted package order. The role is an endpoint, never the signing ID.
const ROLES: [usize; 9] = [11, 21, 15, 14, 9, 8, 13, 12, 19];
const NODE_ROLES: [usize; 10] = [11, 21, 15, 14, 9, 8, 13, 12, 6, 19];
type Record = [u64; 512];

struct Bank {
    policy: super::policy::Policy,
    services: [Option<Service>; 22],
    root: Root<'static>,
    records: u64,
    loan: u64,
    tmpfs: u64,
    net: u64,
    dma: u64,
    clock: ClockScale,
    owner: AtomicU64,
    active: AtomicU64,
    node: Option<node::Devices>,
}

static BANK: Once<Bank> = Once::new();

fn network(boot: &BootInfo<'_>) -> bool {
    if matches!(machine::MACHINE, 62 | 258) {
        return boot.memory().any(|r| {
            r.kind == MMIO
                && r.va == 0xffff_ffff_e1c1_0000
                && r.pa.is_multiple_of(4 * PAGE)
                && r.bytes == 4 * PAGE
                && r.attr == 2
                && r.flags == 3
        });
    }
    let (va, pa) = if machine::MACHINE == 183 {
        (0xffff_ffff_e100_0200u64, 0x0a00_0000)
    } else {
        (0xffff_ffff_e180_0000, 0x1000_2000)
    };
    if !boot.memory().any(|r| {
        r.kind == MMIO
            && r.va == (va & !(PAGE - 1))
            && r.pa == pa
            && r.bytes == PAGE
            && r.attr == 2
            && r.flags == 3
    }) {
        return false;
    }
    // SAFETY: The loader granted the containing transport page as MMIO.
    unsafe {
        ptr::read_volatile(va as *const u32) == 0x74726976
            && ptr::read_volatile((va + 8) as *const u32) == 1
    }
}

pub(super) fn setup(
    boot: &'static BootInfo<'static>,
    approval: &Approval<'_>,
    root: Root<'static>,
    ram: &mut Ram,
    tables: &mut Tables,
) -> Result<(), &'static str> {
    if BANK.get().is_some() {
        return Err("duplicate native service bank");
    }
    let mut services = [None; 22];
    let clustered = approval.contains("virtio-blk");
    let roles: &[usize] = if clustered { &NODE_ROLES } else { &ROLES };
    for (i, &role) in roles.iter().enumerate() {
        services[role] = Some(Service::load(
            boot,
            approval,
            tables,
            ram,
            3 + i as u32,
            1 + i as u64,
        )?);
    }
    let present = network(boot);
    let node = if clustered {
        if !present {
            return Err("cluster network device missing");
        }
        Some(node::Devices::start(
            boot,
            root,
            services[6].unwrap(),
            ram,
            tables,
        )?)
    } else {
        None
    };
    if !present {
        log(format_args!(
            "GLENDA:NATIVE network disabled, no virtio-net grant"
        ));
    }
    let bank = Bank {
        node,
        policy: super::policy::Policy::load(root)?,
        services,
        root,
        records: machine::DIRECT + ram.take(22 * PAGE, PAGE)?,
        loan: machine::DIRECT + ram.take(LIMIT, PAGE)?,
        tmpfs: machine::DIRECT + ram.take(16 * M, PAGE)?,
        net: if present {
            machine::DIRECT + ram.take(8 * M, PAGE)?
        } else {
            0
        },
        dma: if present { ram.take(2 * M, PAGE)? } else { 0 },
        clock: boot.clock_scale(),
        owner: AtomicU64::new(0),
        active: AtomicU64::new(0),
    };
    // SAFETY: The new execution control page has no live borrowers.
    let p = unsafe { &mut *(bank.records as *mut Record) };
    p[0] = gate as *const () as u64;
    p[1] = machine::MACHINE.into();
    p[2] = bank.loan;
    p[3] = LIMIT;
    p[21..26].copy_from_slice(&[1, 1, 0, 1, 1]);
    p[26..30].fill(1000);
    p[30] = 0o022;
    p[34] = 1;
    p[500] = 0x31414e47;
    p[501] = 7;
    let bank = BANK.call_once(|| bank);
    if bank.forward(0, 8, 80, [0; 4]) != 0 {
        return Err("native process registration");
    }
    bind(1, 1, 0)?;
    Ok(())
}

pub(super) fn owns(va: u64, n: u64) -> bool {
    BANK.get()
        .is_some_and(|b| va >= b.loan && va.checked_add(n).is_some_and(|end| end <= b.loan + LIMIT))
}

fn error(code: u64) -> u64 {
    code.wrapping_neg()
}

pub(super) fn call(h: u64, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let Some(bank) = BANK.get() else {
        return if h == 0 && op == 18 { 0 } else { error(38) };
    };
    if bank.owner.load(Relaxed) != 0 {
        return error(35);
    }
    if h == 0 && op == 18 {
        return bank.records;
    }
    if h == 0 && matches!(op, 22 | 23 | 25..=28 | 30 | 31) {
        return wait::request(bank, op, a, b, c, d).unwrap_or_else(|e| e) as u64;
    }
    if matches!(op, 191 | 192) {
        return error(1);
    }
    match (h, op) {
        (9, 34) if !bank.policy.eventfd => return error(13),
        (13, 3) if !bank.policy.permits_bind(b) => return error(13),
        (13, 11) => {
            // The network provider can auto-bind an unbound socket on
            // listen. Require an explicitly bound endpoint instead.
            if !bank.policy.permits_listen() {
                return error(13);
            }
            let bound = bank.forward(0, 13, 8, [a, 0, 0, 0]);
            if (bound as i64) < 0 {
                return bound;
            }
            if !bank.policy.permits_bind(bound) {
                return error(13);
            }
        }
        _ => {}
    }
    bank.forward(0, h, op, [a, b, c, d])
}
extern "C" fn gate(h: u64, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let Some(bank) = BANK.get() else {
        return error(38);
    };
    let from = bank.owner.load(Relaxed);
    if from == 0 {
        return error(1);
    }
    bank.forward(from, h, op, [a, b, c, d])
}

impl Bank {
    // The node provisioning blob, signed execution services and the
    // controller executable are not members of a child Unix filesystem.
    // Apply the same visibility rule on enumeration and named access.
    fn exported(&self, path: &[u8]) -> bool {
        self.node.is_none()
            || path.starts_with(b"usr/")
            || matches!(path, b"lib/ld-glenda.so.1" | b"lib/libprobe.so")
    }
    fn public_name(&self, index: usize) -> Option<&[u8]> {
        if self.node.is_none() {
            return self.root.name(index);
        }
        (0..)
            .map_while(|i| self.root.name(i))
            .filter(|name| self.exported(name))
            .nth(index)
    }
    fn root_file(&self, svc: Service, [a, b, c, d]: [u64; 4]) -> u64 {
        let fail = if d == 0 { error(2) } else { 0 };
        if b == 0 || b > 4095 || !svc.owns(a, b) {
            return fail;
        }
        // SAFETY: A stopped service supplied this range in its own image.
        let name = unsafe { core::slice::from_raw_parts(a as *const u8, b as usize) };
        if !self.exported(name) {
            return fail;
        }
        let Ok(data) = self.root.get(name) else {
            return fail;
        };
        if d == 0 {
            return data.len() as u64;
        }
        if c.checked_add(d).is_none_or(|end| end > data.len() as u64) {
            return 0;
        }
        data.as_ptr() as u64 + c
    }
    fn forward(&self, from: u64, h: u64, op: u64, args: [u64; 4]) -> u64 {
        let [a, b, c, d] = args;
        match (from, h, op) {
            (9, 0, 19 | 20) => {
                let Some(files) = self.services[9] else {
                    return error(38);
                };
                if op == 19 {
                    return self.root_file(files, args);
                }
                let Some(path) = self.public_name(a as usize) else {
                    return 0;
                };
                let n = path.len() as u64;
                if d != 0 || n > c || !files.owns(b, n) {
                    return error(14);
                }
                // SAFETY: The exclusive caller's buffer is disjoint from the
                // read-only root. Only initialized path bytes are copied.
                unsafe {
                    ptr::copy_nonoverlapping(path.as_ptr(), b as *mut u8, path.len());
                }
                return n;
            }
            (14 | 15, 0, 7) => return self.clock.nanos(machine::ticks()),
            (14, 0, 12) => return crate::sources::wall_ns(),
            (9 | 15, 0, 10) => {
                if a > LIMIT || b > LIMIT - a {
                    return error(14);
                }
                // SAFETY: The active request exclusively lends these bytes.
                let dst = unsafe {
                    core::slice::from_raw_parts_mut((self.loan + a) as *mut u8, b as usize)
                };
                return crate::sources::random(dst).map_or_else(|e| e as u64, |()| b);
            }
            (9, 10, 2) => {
                if a > LIMIT {
                    return error(14);
                }
                // SAFETY: The terminal write length was bounded by the loan.
                for &byte in
                    unsafe { core::slice::from_raw_parts(self.loan as *const u8, a as usize) }
                {
                    machine::put(byte);
                }
                return a;
            }
            (9, 10, 1) => {
                if a == 0 {
                    return 0;
                }
                if b != 0 {
                    return error(11);
                }
                // Keep non-console FD 0 aliases on their actual read path.
                // This tag is written only by the privileged console gateway.
                // SAFETY: The calling file service is stopped in the gate.
                unsafe {
                    (*((self.records + 9 * PAGE) as *mut Record))[7] = 0x314e4954;
                }
                return error(11);
            }
            (9, 10, 3) => return error(25),
            (9, 10, 4) => return wait::console_events(a),
            (0, 15, 1..=18) if self.node.is_some() => {}
            (0, 8 | 9 | 13, 191) | (0, 9, 192) if self.node.is_some() => {}
            (0, 8, 4..=6 | 80..=92)
            | (0, 9, 1..=16 | 18..=25 | 28 | 30 | 31 | 34..=37 | 44 | 45 | 47 | 49 | 58 | 63)
            | (0, 12, 1..=10)
            | (0, 21, 80..=88)
            | (0, 13, 1..=4 | 8 | 11 | 12 | 16 | 17 | 19 | 20)
            | (9, 13, 2..=7 | 9 | 10 | 18 | 21..=23)
            | (9, 8, 17 | 18 | 20 | 21)
            | (9, 11, 1..=10)
            | (12, 9, 21)
            | (12, 14, 1..=4)
            | (12, 21, 1..=5)
            | (13, 15, 1..=13 | 16..=18 | 21..=23)
            | (15, 19, 1..=3 | 5) => {}
            _ => return error(38),
        }
        if self.net == 0 && (h == 15 || h == 19 || (h == 13 && op == 1 && a == 2)) {
            return error(100);
        }
        let Some(service) = self.services[h as usize] else {
            return error(38);
        };
        if self.active.fetch_or(1 << h, Relaxed) & (1 << h) != 0 {
            return error(35);
        }
        self.owner.store(h, Relaxed);
        let src = self.records + from * PAGE;
        let dst = self.records + h * PAGE;
        {
            // SAFETY: Only the executing service's page is mutably borrowed.
            // The single-CPU caller is suspended and does not alias the callee.
            let (p, q) = unsafe { (&mut *(dst as *mut Record), &*(src as *const Record)) };
            p.fill(0);
            p[0] = gate as *const () as u64;
            p[1] = machine::MACHINE.into();
            p[2] = self.loan;
            p[3] = LIMIT;
            p[4..8].copy_from_slice(&args);
            p[8..19].copy_from_slice(&q[8..19]);
            p[21..31].copy_from_slice(&q[21..31]);
            if h == 13 && op == 191 {
                p[500] = 0x31414e47;
            }
            if h == 8 || h == 21 {
                p[500] = 0x31414e47;
                p[34] = if h == 21 && from == 0 {
                    super::threads::logical(q[34])
                } else {
                    q[34]
                };
            }
            if h == 9 {
                p[19] = crate::sources::wall_ns() / 1_000_000_000;
                p[32] = self.tmpfs;
                p[33] = 16 * M;
                p[500] = 0x31414e47;
                p[501] = 7;
            }
            if h == 15 {
                p[26] = self.net;
                p[27] = 8 * M;
            }
            if h == 19 {
                p[26] = machine::DIRECT + self.dma;
                p[27] = 2 * M;
                p[28] = self.dma;
            }
        }
        let result = service.invoke(op, dst);
        // SAFETY: Distinct pages; only result and metadata words return.
        unsafe {
            ptr::copy_nonoverlapping((dst as *const u64).add(7), (src as *mut u64).add(7), 12);
        }
        self.owner.store(from, Relaxed);
        self.active.fetch_and(!(1 << h), Relaxed);
        result
    }
}
