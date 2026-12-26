//! Native, single-thread AArch64 module carrier. The supervisor owns the
//! private page table and the pinned grant until the last user return and
//! TLBI. A module has a local CSpace, not a Host or an admin capability.
use super::*;
use core::sync::atomic::{AtomicU64, Ordering};

mod lifecycle;
pub mod tool;
mod view;
mod workers;
pub use lifecycle::Flight;
pub use view::ViewLink;
pub use workers::{WorkerLink, WorkerReceiver};

const BIG: u64 = 2 << 20;
const PAGE: u64 = 4096;
const GNA: u64 = BIG + 0x18000;
const STACK: u64 = BIG + PAGE;
const STACK_BYTES: u64 = 65536;
const SEND: u64 = 1 << 10;
const RECV: u64 = 1 << 11;
const PROXY: u64 = 0x15;
const PRIVATE: u64 = 0x16;
const MANAGE: u64 = 6;
const LOCAL: [u64; 4] = [0x11, 0x12, 0x13, 0x14];

/// (type, index, local handle, allowed rights, binding generation). These
/// are all Endpoint grants (class 6). GMS1 never contains manager handles.
pub type Grant = (u16, u32, u64, u64, u64);
pub type Initial = (u64, u64, [u64; 4]);

fn fresh() -> Result<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(1 << 47);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |x| x.checked_add(32))
        .map_err(|_| EXHAUSTED)
}

/// An imported view and three unadvertised receivers. Identity checks
/// include the owning space, not merely the numeric values of its slots.
pub struct Exports {
    owner: u64,
    roots: [(u64, View); 4],
}

impl Exports {
    pub fn install(space: &mut Space<32>) -> Result<Self> {
        if space.partition() != 1 || space.lookup(ADMIN).is_ok() {
            return Err(DENIED);
        }
        let owner = space.ensure_instance()?;
        let base = fresh()?;
        let mut n = 0;
        let build = (|| {
            for (i, rights) in [SEND, RECV, RECV, RECV].into_iter().enumerate() {
                let oid = base + i as u64 + 8;
                space.install(oid, oid, 6, rights, false)?;
                n += 1;
            }
            let roots = core::array::from_fn(|i| {
                let h = base + i as u64 + 8;
                (h, space.lookup(h).expect("just installed"))
            });
            Ok(Self { owner, roots })
        })();
        if build.is_err() {
            for i in (0..n).rev() {
                space.close(base + i + 8)?;
            }
        }
        build
    }

    pub fn grants(&self, space: &Space<32>) -> Result<[Grant; 4]> {
        if space.identity() != self.owner || space.partition() != 1 {
            return Err(DENIED);
        }
        for &(h, v) in &self.roots {
            if space.lookup(h)? != v {
                return Err(STALE);
            }
        }
        Ok(core::array::from_fn(|i| {
            let (h, v) = self.roots[i];
            (
                if i == 0 { 2 } else { 3 },
                i.saturating_sub(1) as u32,
                h,
                v.rights,
                v.branch,
            )
        }))
    }

    pub fn retire(self, space: &mut Space<32>) -> Result<()> {
        self.grants(space)?;
        for (h, _) in self.roots.into_iter().rev() {
            space.close(h)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct Layout {
    pub root: u64,
    pub base: u64,
    pub physical: [u64; 3],
    pub code: u64,
    pub ro: u64,
    pub data: u64,
    pub entry: u64,
}
impl Layout {
    fn check(self, boot: &super::Layout<'_>) -> Result<()> {
        if boot.page != PAGE
            || boot.machine != 183
            || boot.va_bits < 32
            || boot.window_bytes < PAGE
            || boot.window_bytes > BIG / 2
            || boot.window_bytes % PAGE != 0
            || self.base == 0
            || self.base % BIG != 0
            || self.root == 0
            || self.root % PAGE != 0
            || self.base.checked_add(3 * BIG).ok_or(RANGE)? > 1 << (boot.va_bits - 1).min(47)
            || self.entry % 4 != 0
            || self.entry < self.base
            || self.entry - self.base >= self.code
        {
            return Err(INVALID);
        }
        let mut size = 0;
        for n in [self.code, self.ro, self.data] {
            if n == 0 || n % PAGE != 0 || n > BIG - size {
                return Err(RANGE);
            }
            size += n;
        }
        for (i, &pa) in self.physical.iter().enumerate() {
            if pa == 0
                || pa % BIG != 0
                || pa.checked_add(BIG).is_none()
                || (pa..pa + BIG).contains(&self.root)
                || self.physical[..i].contains(&pa)
            {
                return Err(RANGE);
            }
        }
        Ok(())
    }

    fn tx(&self) -> u64 {
        self.base + 2 * BIG
    }
    fn stack_top(&self) -> u64 {
        self.base + STACK + STACK_BYTES
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Stopped,
    Ready,
    Running,
    Isolated,
    Retired,
}

struct Thread {
    boot_space: u64,
    ram: (u64, View, u64),
    layout: Layout,
    local: Space<32>,
    exports: Option<Exports>,
    principal: u64,
    initial: Initial,
    decision: u64,
    state: State,
    pending: bool,
}
impl Thread {
    fn verify(&self, space: &Space<256>) -> Result<()> {
        if self.state == State::Retired
            || space.identity() != self.boot_space
            || require(space, ADMIN, 4, CTL | BIND)?.oid != SPACE
            || require(space, self.ram.0, 1, CTL | CREATE)? != self.ram.1
        {
            return Err(DENIED);
        }
        Ok(())
    }

    fn run(&mut self, space: &Space<256>, root: u64, decision: u64) -> Result<Initial> {
        require(&self.local, LOCAL[2], 3, Q)?;
        self.run_authorized(space, root, decision)
    }

    fn run_authorized(&mut self, space: &Space<256>, root: u64, decision: u64) -> Result<Initial> {
        self.verify(space)?;
        if self.state != State::Ready {
            return Err(BUSY);
        }
        if self.layout.root != root || decision <= self.decision {
            return Err(DENIED);
        }
        self.state = State::Running;
        self.decision = decision;
        Ok(self.initial)
    }

    fn save(&mut self, decision: u64, pc: u64, sp: u64) -> Result<()> {
        if self.state != State::Running || decision != self.decision {
            return Err(STALE);
        }
        let l = self.layout;
        if !(l.base..l.base + l.code).contains(&pc)
            || pc % 4 != 0
            || sp % 16 != 0
            || !(l.base + STACK + 16..=l.stack_top()).contains(&sp)
        {
            self.state = State::Isolated;
            return Err(INVALID);
        }
        self.state = State::Ready;
        Ok(())
    }
}

pub struct UserModule {
    thread: Thread,
    manager: Space<8>,
    commands: lifecycle::Commands,
}

impl UserModule {
    /// Register an unpublished private root prepared by the pinned boot
    /// allocator. Frame 0 contains RX/R/RW, frame 1 a guarded stack, GNA
    /// page and heap, frame 2 the writable TX and read-only RX windows.
    /// The caller seals aliases before the first ready transition.
    pub fn register(
        space: &mut Space<256>,
        boot: &BootInfo<'_>,
        layout: Layout,
        rx: &mut [u8],
        gna: &mut [u8],
    ) -> Result<Self> {
        Self::register_kind(space, boot, layout, rx, gna, false)
    }
    fn register_kind(
        space: &mut Space<256>,
        boot: &BootInfo<'_>,
        layout: Layout,
        rx: &mut [u8],
        gna: &mut [u8],
        native: bool,
    ) -> Result<Self> {
        let id = boot
            .grants()
            .enumerate()
            .find_map(|(i, g)| {
                let end = g.base.checked_add(g.bytes)?;
                (g.kind == 1
                    && g.aux[1] == 0
                    && layout
                        .physical
                        .iter()
                        .all(|&p| p >= g.base && p.checked_add(BIG).is_some_and(|e| e <= end)))
                .then_some(crate::invoke::FIRST_GRANT + i as u64)
            })
            .ok_or(DENIED)?;
        Self::create_kind(
            space,
            &super::Layout::from_boot(boot),
            layout,
            id,
            rx,
            gna,
            native,
        )
    }

    #[cfg(test)]
    fn create(
        space: &mut Space<256>,
        boot: &super::Layout<'_>,
        layout: Layout,
        id: u64,
        rx: &mut [u8],
        gna: &mut [u8],
    ) -> Result<Self> {
        Self::create_kind(space, boot, layout, id, rx, gna, false)
    }
    fn create_kind(
        space: &mut Space<256>,
        boot: &super::Layout<'_>,
        layout: Layout,
        id: u64,
        rx: &mut [u8],
        gna: &mut [u8],
        native: bool,
    ) -> Result<Self> {
        layout.check(boot)?;
        let source = require(space, id, 1, CTL | CREATE)?;
        if source.oid != id
            || space.partition() != 1
            || require(space, ADMIN, 4, CTL | BIND)?.oid != SPACE
        {
            return Err(DENIED);
        }
        if rx.len() as u64 != boot.window_bytes || gna.len() as u64 != PAGE {
            return Err(RANGE);
        }
        let boot_space = space.ensure_instance()?;
        let base = fresh()?;
        let mut manager = Space::<8>::new(1);
        let mut local = Space::<32>::new(1);
        local.ensure_instance()?;
        for (i, (ty, rights, delegated)) in [
            (5, CTL | BIND | RUN, Q | WAIT | SIGNAL),
            (4, Q | BIND | CREATE, Q),
            (3, Q | BIND | 256, Q),
            (7, Q | WAIT | SIGNAL | BIND, Q | WAIT),
        ]
        .into_iter()
        .enumerate()
        {
            manager.install(i as u64 + 1, base + i as u64, ty, rights | delegated, true)?;
            local.install(LOCAL[i], base + i as u64, ty, delegated, true)?;
        }
        let principal = base + 4;
        let client_epoch = base + 5;
        manager.ensure_instance()?;
        if !native {
            manager.install(MANAGE, base + 6, 6, SEND, true)?;
            local.install(PRIVATE, base + 6, 6, RECV, true)?;
        }
        manager.install(7, base + 7, 6, if native { RECV | CTL } else { RECV }, true)?;
        local.install(PROXY, base + 7, 6, SEND, true)?;
        let exports = if native {
            None
        } else {
            Some(Exports::install(&mut local)?)
        };
        let bytes = if native { PAGE } else { 64 };
        // 0520 mode=0 has no external handler. Use the actual wire layout,
        // including the zeroed Control tail and the native entry registers.
        let mut config = [0; 1024];
        output(
            &mut config,
            0x520,
            &[
                2,
                3,
                4,
                layout.tx(),
                layout.tx() + boot.window_bytes,
                layout.entry,
                layout.stack_top(),
                0,
                layout.base + GNA,
                bytes,
                PROXY,
                layout.tx() + boot.window_bytes,
                0,
                0,
                0,
                0,
            ],
        );
        let initial = configure(&manager, &local, &layout, boot.window_bytes, &config, bytes)?;
        let lease = space.admit(id, CTL | CREATE)?;
        rx.fill(0);
        write(
            rx,
            &[
                0x1_31525147,
                256 | (u64::from(boot.order) << 32) | (12 << 40) | (183 << 48),
                boot.window_bytes,
                1,
                boot.features,
                layout.tx(),
                layout.tx() + boot.window_bytes,
                LOCAL[3],
            ],
        );
        write(&mut rx[192..], &[1]);
        write(
            &mut rx[256..],
            &[
                0x1_31545347,
                LOCAL[0],
                LOCAL[1],
                LOCAL[2],
                LOCAL[3],
                0,
                1,
                principal,
                boot.nonce,
                0,
                boot.cpu_count,
                boot.clock_hz,
                boot.features,
                boot.va_bits.into(),
                boot.pa_bits.into(),
                0,
            ],
        );
        gna.fill(0);
        write(
            gna,
            &[
                0x31414e47,
                client_epoch,
                layout.base + GNA + PAGE,
                1,
                layout.base + GNA + PAGE,
                PAGE,
                0,
                0,
            ],
        );
        Ok(Self {
            thread: Thread {
                boot_space,
                ram: (id, source, lease),
                layout,
                local,
                exports,
                principal,
                initial,
                decision: 0,
                state: State::Stopped,
                pending: false,
            },
            manager,
            commands: lifecycle::Commands::new(base + 9),
        })
    }

    pub fn grants(&self) -> Result<[Grant; 5]> {
        let t = &self.thread;
        let v = require(&t.local, PRIVATE, 6, RECV)?;
        if v.oid != require(&self.manager, MANAGE, 6, SEND)?.oid {
            return Err(DENIED);
        }
        let [a, b, c, d] = t.exports.as_ref().ok_or(STALE)?.grants(&t.local)?;
        Ok([(1, 0, PRIVATE, v.rights, v.branch), a, b, c, d])
    }
    pub fn ready(&mut self, space: &Space<256>) -> Result<()> {
        self.thread.verify(space)?;
        require(&self.manager, 1, 5, RUN)?;
        self.grants()?;
        if self.thread.state != State::Stopped {
            return Err(BUSY);
        }
        self.thread.state = State::Ready;
        Ok(())
    }
    pub fn run(&mut self, space: &Space<256>, root: u64, decision: u64) -> Result<Initial> {
        if self.thread.pending || self.commands.finished() {
            return Err(BUSY);
        }
        self.thread.run(space, root, decision)
    }
    pub fn save(&mut self, decision: u64, pc: u64, sp: u64) -> Result<()> {
        self.thread.save(decision, pc, sp)
    }
    /// Called after the supervisor has withdrawn the complete user root,
    /// invalidated translations and fenced any outstanding clients.
    pub fn retire(&mut self, space: &mut Space<256>) -> Result<()> {
        let t = &mut self.thread;
        t.verify(space)?;
        if t.pending
            || !matches!(t.state, State::Stopped | State::Ready)
            || !self.commands.drained()
        {
            return Err(BUSY);
        }
        t.exports.take().ok_or(STALE)?.retire(&mut t.local)?;
        space.complete(t.ram.2)?;
        t.local = Space::new(1);
        self.manager = Space::new(1);
        t.state = State::Retired;
        Ok(())
    }
}

fn configure(
    manager: &Space<8>,
    local: &Space<32>,
    l: &Layout,
    win: u64,
    c: &Control,
    bytes: u64,
) -> Result<Initial> {
    if word(c, 0) != 0x1_31434947
        || word(c, 1) != 0x0001_00a0_0000_0520
        || word(c, 3) != 0
        || c[160..].iter().any(|&v| v != 0)
    {
        return Err(BAD_ABI);
    }
    let [
        cs,
        aspace,
        notify,
        tx,
        rx,
        pc,
        sp,
        tls,
        b0,
        b1,
        b2,
        b3,
        cpu,
        mode,
        handler,
        tag,
    ] = core::array::from_fn(|i| word(c, 4 + i));
    for (alias, h, ty, mask) in [
        (1, LOCAL[0], 5, CTL | BIND | RUN),
        (cs, LOCAL[1], 4, Q | BIND | CREATE),
        (aspace, LOCAL[2], 3, Q | BIND | 256),
        (notify, LOCAL[3], 7, Q | BIND | WAIT | SIGNAL),
        (7, b2, 6, RECV),
    ] {
        if require(manager, alias, ty, mask)?.oid
            != require(local, h, ty, if ty == 6 { SEND } else { Q })?.oid
        {
            return Err(DENIED);
        }
    }
    if [cpu, mode, handler, tag, tls] != [0; 5]
        || tx != l.tx()
        || rx != tx + win
        || b3 != rx
        || b0 != l.base + GNA
        || b1 != bytes
        || b2 != PROXY
        || pc != l.entry
        || sp != l.stack_top()
        || local.lookup(ADMIN).is_ok()
    {
        return Err(INVALID);
    }
    Ok((pc, sp, [b0, b1, b2, b3]))
}

#[cfg(test)]
mod tests;
