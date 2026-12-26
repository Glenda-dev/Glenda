//! Native QEMU-only activation of distinct external storage. These frames
//! never enter the ordinary allocator, HHDM, guest, or DMA paths.
use super::{BIG, INITIAL, PAGE, Ram, Result, Tables, log, machine};
use glenda_core::{
    boot::{BootInfo, DEFERRED},
    carrier::{
        Hosted, HostedConfig,
        shared::{Pool, Source},
    },
};
use glenda_module::{
    assembly::{
        Instance, Module, Start,
        fabric::{self, APP, Device, NIC, Profile},
        rescue,
    },
    product::Root,
};
use spin::Mutex;
mod call;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Window {
    pub pa: u64,
    pub bytes: u64,
    pub child_oid: u64,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Permit {
    pub manager_epoch: u64,
    pub alloc_gen: u64,
    pub join_gen: u64,
    pub offset: u64,
    pub bytes: u64,
    pub write: bool,
}
static MEMORY: Mutex<Option<Hosted>> = Mutex::new(None);
struct Service {
    mapping: HostedConfig,
    stage: u64,
    pc: [u64; 7],
    tx: u64,
    pa: u64,
}
struct Fabric {
    node: u64,
    nic: Window,
    epoch: u64,
    app: Option<Service>,
}
static STATE: Mutex<Option<Fabric>> = Mutex::new(None);
static POOL: Mutex<Pool<65536, 512>> = Mutex::new(Pool::new());
static ALIAS: Mutex<[u64; 128]> = Mutex::new([0; 128]);
const TEMP: u64 = 0xffff_fffe_4000_0000;
const VA: u64 = 0xffff_fffe_6000_0000;

fn alias(pa: u64, bytes: u64, write: bool, f: impl FnOnce(*mut u8)) -> Result<()> {
    let start = pa & !(PAGE - 1);
    let end = pa
        .checked_add(bytes)
        .and_then(|v| v.checked_next_multiple_of(PAGE))
        .ok_or("alias overflow")?;
    if bytes == 0 || end - start > APP {
        return Err("alias geometry");
    }
    let ptes = ALIAS.lock();
    let slot = |i: u64| (ptes[(i / BIG) as usize] + (i % BIG) / PAGE * 8) as *mut u64;
    // SAFETY: Only the owner of ALIAS may edit these pinned CorePool tables or
    // use this local synchronous mapping. No references may outlive f.
    unsafe {
        for i in (0..end - start).step_by(PAGE as usize) {
            slot(i).write_volatile(machine::leaf(
                start + i,
                if write { 3 } else { 1 },
                0,
                false,
            ));
            machine::invalidate_alias(TEMP + i);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        f((TEMP + (pa - start)) as *mut u8);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        for i in (0..end - start).step_by(PAGE as usize) {
            slot(i).write_volatile(0);
            machine::invalidate_alias(TEMP + i);
        }
    }
    Ok(())
}

pub(crate) fn with_range(
    window: &Window,
    off: u64,
    bytes: u64,
    write: bool,
    f: impl FnOnce(*mut u8),
) -> Result<()> {
    let state = STATE.lock();
    let st = state.as_ref().ok_or("no fabric")?;
    if window != &st.nic {
        st.verify(window, write)?;
    }
    if !off.checked_add(bytes).is_some_and(|e| e <= window.bytes) {
        return Err("window bounds");
    }
    alias(window.pa + off, bytes, write, f)
}
impl Fabric {
    fn verify(&self, w: &Window, write: bool) -> Result<u64> {
        let app = self.app.as_ref().ok_or("no app frame")?;
        let frame = POOL
            .lock()
            .lookup(w.child_oid)
            .map_err(|_| "stale shared frame")?;
        if frame.offset + app.pa != w.pa || frame.bytes != w.bytes || write && !frame.write {
            return Err("frame authority");
        }
        Ok(frame.join_gen)
    }
}
pub(crate) fn rnic(node: u64) -> Result<Window> {
    STATE
        .lock()
        .as_ref()
        .filter(|s| s.node == node)
        .map(|s| s.nic)
        .ok_or("RNIC assignment")
}
pub(crate) fn shared(node: u64, permit: Permit) -> Result<Window> {
    let mut state = STATE.lock();
    let st = state
        .as_mut()
        .filter(|s| s.node == node)
        .ok_or("fabric assignment")?;
    let epoch = st.epoch;
    let app = st.app.as_mut().ok_or("no application region")?;
    let key = POOL.lock().source_epoch();
    let result = app.request(
        0x105,
        [
            permit.offset,
            permit.bytes,
            permit.alloc_gen,
            permit.join_gen,
        ],
        [
            key,
            epoch,
            permit.manager_epoch,
            node,
            if permit.write { 352 } else { 288 },
            12,
            permit.offset,
            0,
        ],
    )?;
    Ok(Window {
        pa: app.pa + permit.offset,
        bytes: permit.bytes,
        child_oid: result,
    })
}
/// # Safety
/// The owner has blocked new application access, detached every mapping
/// and drained all translations and outstanding uses of this exact frame.
pub(crate) unsafe fn release(node: u64, window: Window) -> Result<()> {
    let mut state = STATE.lock();
    let st = state
        .as_mut()
        .filter(|s| s.node == node)
        .ok_or("fabric assignment")?;
    let join = st.verify(&window, false)?;
    let app = st.app.as_mut().ok_or("missing application region")?;
    app.request(
        0x106,
        [window.pa - app.pa, window.bytes, window.child_oid, join],
        [0; 8],
    )?;
    Ok(())
}
fn checked(boot: &BootInfo<'_>, d: Device) -> Result<u64> {
    boot.memory()
        .find(|r| {
            r.kind == DEFERRED
                && u64::from(r.resource) == d.slot
                && r.attr == 0
                && r.flags == 0
                && r.va == 0
                && r.bytes == d.bytes
        })
        .map(|r| r.pa)
        .ok_or("missing signed Deferred assignment")
}

pub(super) fn prepare(
    boot: &BootInfo<'_>,
    root: Root<'_>,
    tables: &mut Tables,
    ram: &mut Ram,
) -> Result<()> {
    let Some(p) = Profile::read(root)? else {
        return Ok(());
    };
    if boot.features() & 32 != 0 {
        return Err("QEMU coherent hardware claim");
    }
    let mut ptes = ALIAS.lock();
    for (i, ptr) in ptes.iter_mut().enumerate() {
        *ptr = tables.reserve_alias_page(TEMP + i as u64 * BIG)?;
    }
    drop(ptes);
    let pa = checked(boot, p.nic)?;
    let mut header = [0; 3];
    alias(pa, 24, false, |v| {
        for (i, value) in header.iter_mut().enumerate() {
            // SAFETY: only the three aligned words of the signed RNIC BAR.
            *value = unsafe { v.cast::<u64>().add(i).read_volatile() };
        }
    })?;
    if header != [0x3143494e52, p.node, NIC] {
        return Err("RNIC identity");
    }
    let nic = Window {
        pa,
        bytes: NIC,
        child_oid: 0,
    };
    let app = if let Some(d) = p.app {
        Some(Service::load(boot, root, tables, ram, p, d)?)
    } else {
        None
    };
    log(format_args!(
        "GLENDA:FABRIC node={} profile=2 RNIC={} app={} deferred",
        p.node,
        NIC,
        app.is_some()
    ));
    *STATE.lock() = Some(Fabric {
        node: p.node,
        nic,
        epoch: p.epoch,
        app,
    });
    Ok(())
}

struct Transaction {
    op: u64,
    args: [u64; 4],
    tx: u64,
    app: u64,
    initialize: bool,
    result: Option<Result<u64>>,
}
static PENDING: Mutex<Option<Transaction>> = Mutex::new(None);

fn control(c: &mut [u8; 1024], op: u64, record: [u64; 8]) {
    c.fill(0);
    c[..8].copy_from_slice(&0x1_31434947u64.to_le_bytes());
    c[8..16].copy_from_slice(&(0x0001_0060_0000_0000 | op).to_le_bytes());
    for (i, w) in record.iter().enumerate() {
        c[32 + 8 * i..40 + 8 * i].copy_from_slice(&w.to_le_bytes());
    }
}

impl Transaction {
    fn execute(&self) -> Result<u64> {
        let first = INITIAL.lock();
        let running = MEMORY.lock();
        let host = running.as_ref().ok_or("memory offline")?;
        let m = &host.running_manager(&first).map_err(|_| "memory branch")?;
        let mut pool = POOL.lock();
        if self.op == 0x106 {
            pool.fenced(m, self.args[2]).map_err(|_| "shared fence")?;
            let ticket = pool.release(m, self.args).map_err(|_| "0106 release")?;
            return pool.drained(m, ticket).map_err(|_| "0106 completion");
        }
        // SAFETY: Exclusive running memory service has synchronously called
        // this gate. TX was initialized in the stopped state by request().
        let c = unsafe { ((self.tx + 1024) as *const [u8; 1024]).read() };
        let ticket = pool.make(m, self.args, &c).map_err(|_| "0105 admission")?;
        let [off, len, _, _] = self.args;
        let ok = if self.initialize {
            alias(self.app + off, len, true, |ptr| {
                // SAFETY: exact range with consumed initialize permission.
                unsafe {
                    ptr.write_bytes(0, len as usize);
                }
            })
            .is_ok()
        } else {
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            true
        };
        let frame = pool.finish(m, ticket, ok).map_err(|_| "0105 completion")?;
        Ok(frame.child_oid)
    }
}
extern "C" fn gate(h: u64, op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let mut pending = PENDING.lock();
    let Some(t) = pending.as_mut() else {
        return u64::MAX;
    };
    if h != 0x14
        || op != t.op
        || !matches!(op, 0x105 | 0x106)
        || t.args != [a, b, c, d]
        || t.result.is_some()
    {
        return u64::MAX;
    }
    t.result = Some(t.execute());
    0
}
extern "C" fn fatal(_a: u64, _b: u64) -> ! {
    crate::platform::fail("memory adapter fault")
}

impl Service {
    fn request(&mut self, op: u64, args: [u64; 4], admission: [u64; 8]) -> Result<u64> {
        // SAFETY: The private operation record and TX.Control belong to this stopped carrier.
        unsafe {
            ((self.mapping.tls + 256) as *mut [u64; 6])
                .write([op, 0x14, args[0], args[1], args[2], args[3]]);
            control(&mut *((self.tx + 1024) as *mut [u8; 1024]), op, admission);
        }
        let e = {
            let first = INITIAL.lock();
            MEMORY
                .lock()
                .as_mut()
                .ok_or("memory offline")?
                .enter(&first)
                .map_err(|_| "memory enter")?
        };
        *PENDING.lock() = Some(Transaction {
            op,
            args,
            tx: self.tx,
            app: self.pa,
            initialize: admission[3] == 1,
            result: None,
        });
        // SAFETY: Synchronous adapter on registered stack, with exclusive
        // access to TX and a checked private management branch.
        let status = unsafe { call::call(self.pc[6], e.sp, [5, self.mapping.tls + 256, 0, 0].as_ptr()) };
        let transaction = PENDING.lock().take();
        let first = INITIAL.lock();
        MEMORY
            .lock()
            .as_mut()
            .ok_or("memory offline")?
            .leave(&first)
            .map_err(|_| "memory stop")?;
        let t = transaction.ok_or("missing memory transaction")?;
        if status != 0 {
            return Err("memory adapter");
        }
        t.result.ok_or("missing memory reply")?
    }

    #[inline(never)]
    fn load(
        boot: &BootInfo<'_>,
        root: Root<'_>,
        tables: &mut Tables,
        ram: &mut Ram,
        p: Profile,
        d: Device,
    ) -> Result<Self> {
        let (contract, s) = fabric::memory(root, boot.machine())?;
        let app = checked(boot, d)?;
        let pa = ram.take(3 * BIG, BIG)?;
        let direct = machine::DIRECT + pa;
        // SAFETY: New supervisor-private staging RAM under the first lease.
        let stage = unsafe { core::slice::from_raw_parts_mut(direct as *mut u8, BIG as usize) };
        let l = rescue::load(contract, s, boot.machine(), stage)?;
        let table = &mut stage[l.table..l.table + 64];
        table[..16].copy_from_slice(b"GHT1\x01\0\0\0\x40\0\0\0\x02\0\0\0");
        table[16..48].copy_from_slice(&l.description.runtime);
        table[48..56].copy_from_slice(&(fatal as *const () as u64).to_le_bytes());
        table[56..].copy_from_slice(&(fatal as *const () as u64).to_le_bytes());
        let id = 0x100000002;
        let start = Start {
            instance: id,
            generation: 1,
            table: VA + l.table as u64,
            metadata: VA + l.metadata as u64,
            tls_base: VA + l.tls as u64,
            tls_stride: 256,
        };
        let package = root.get(fabric::MEMORY)?;
        let module = Module {
            id: 3,
            size: package.len() as u64,
            file: <sha2::Sha256 as sha2::Digest>::digest(package).into(),
            record: contract.digest(),
            contract,
        };
        let instance = Instance {
            number: 2,
            id: 3,
            role: 2,
            flags: 3,
            threads: 1,
            plan: 2,
        };
        start.write(
            &mut stage[l.start..l.start + 80],
            module,
            instance,
            l.description,
            &[],
            |_| None,
        )?;
        let win = boot.window_bytes();
        if !(4096..=BIG / 2).contains(&win) {
            return Err("memory window");
        }
        let tx = VA + 2 * BIG;
        let pc = l.entries.map(|x| VA + x as u64);
        let cfg = HostedConfig {
            code: [VA, l.rx as u64],
            ro: [VA + l.rx as u64, l.ro as u64],
            data: [VA + (l.rx + l.ro) as u64, l.rw as u64],
            stack: [VA + BIG + PAGE, 65536],
            tx,
            rx: tx + win,
            tls: start.tls_base,
            entry: pc[0],
            invoke_va: gate as *const () as u64,
        };
        // SAFETY: RX is still unpublished, disjoint from the image.
        let scratch = unsafe {
            core::slice::from_raw_parts_mut((direct + 2 * BIG + win) as *mut u8, win as usize)
        };
        let mut host = Hosted::register(
            &mut INITIAL.lock(),
            boot,
            &cfg,
            [pa, pa + BIG, pa + 2 * BIG],
            scratch,
        )
        .map_err(|_| "memory 040A")?;
        machine::publish_code(direct, l.rx as u64);
        for i in 0..3 {
            tables.withdraw_ram(pa + i * BIG)?;
        }
        for ([va, len], flags) in [(cfg.code, 5), (cfg.ro, 1), (cfg.data, 3)] {
            tables.map(tables.root, va, pa + (va - VA), len, flags, 0)?;
        }
        tables.map(tables.root, cfg.stack[0], pa + BIG, cfg.stack[1], 3, 0)?;
        tables.map(tables.root, tx, pa + 2 * BIG, win, 3, 0)?;
        tables.map(tables.root, tx + win, pa + 2 * BIG + win, win, 1, 0)?;
        machine::activate(tables.root, tables.low);
        let mut first = INITIAL.lock();
        for (i, entry) in pc.iter().enumerate().take(3) {
            let e = host.enter(&first).map_err(|_| "memory start")?;
            let args = if i == 0 { e.args } else { [id, 1, i as u64, 0] };
            // SAFETY: Signed RX entry or hook on its registered carrier.
            let result = unsafe { call::call(*entry, e.sp, args.as_ptr()) };
            host.leave(&first).map_err(|_| "memory startup fence")?;
            if result != 0 {
                return Err("memory lifecycle");
            }
        }
        let source = Source {
            backing: d.backing,
            epoch: p.epoch,
            pa: app,
            slot: d.slot,
            device_gen: p.epoch,
            key: boot.nonce(),
            node: p.node,
        };
        let mut spec = [0; 1024];
        control(
            &mut spec,
            0x40d,
            [
                d.backing[0],
                d.backing[1],
                p.epoch,
                d.slot,
                host.manager_space(),
                12,
                2,
                0,
            ],
        );
        let mut pool = POOL.lock();
        // SAFETY: approved test root and PCI discovery supplied this
        // unique Deferred BAR. No hot range or alternate alias is accepted.
        pool.discover(boot, source, false)
            .map_err(|_| "application BAR discovery")?;
        pool.activate(
            boot,
            &mut first,
            &mut host,
            source,
            [source.key, source.device_gen, 0, APP],
            &spec,
        )
        .map_err(|_| "040D activation")?;
        log(format_args!("GLENDA:FABRIC memory ET_REL 040A 040D"));
        *MEMORY.lock() = Some(host);
        Ok(Self {
            pc,
            tx,
            pa: app,
            mapping: cfg,
            stage: pa,
        })
    }
}

/// Linux Persona switches permanently to a private supervisor root. Only
/// the signed memory service's final permissions and the temporary copy
/// slots follow it. Neither external BAR enters the resident RAM allocator.
pub(crate) fn resident(
    boot: &BootInfo<'_>,
    root: Root<'_>,
    next: u64,
    end: u64,
    tables: &mut Tables,
) -> Result<()> {
    let mut original = super::TABLES
        .lock()
        .take()
        .ok_or("Linux fabric boot tables")?;
    prepare(boot, root, &mut original, &mut Ram { next, end })?;
    inherit(tables,&mut *ALIAS.lock())
}

pub(crate) fn switch_alias(other:&mut [u64;128]){
    core::mem::swap(&mut *ALIAS.lock(),other)
}

pub(crate) fn inherit(tables:&mut Tables,alias:&mut [u64;128])->Result<()>{
    let state = STATE.lock();
    let app = state
        .as_ref()
        .and_then(|s| s.app.as_ref())
        .ok_or("Linux app grant")?;
    let cfg = &app.mapping;
    let pa = app.stage;
    for ([va, len], flags) in [(cfg.code, 5), (cfg.ro, 1), (cfg.data, 3)] {
        tables.map(tables.root, va, pa + (va - VA), len, flags, 0)?;
    }
    tables.map(tables.root, cfg.stack[0], pa + BIG, cfg.stack[1], 3, 0)?;
    let win = cfg.rx - cfg.tx;
    tables.map(tables.root, cfg.tx, pa + 2 * BIG, win, 3, 0)?;
    tables.map(tables.root, cfg.rx, pa + 2 * BIG + win, win, 1, 0)?;
    for (i, ptr) in alias.iter_mut().enumerate() {
        *ptr = tables.reserve_alias_page(TEMP + i as u64 * BIG)?;
    }
    Ok(())
}
