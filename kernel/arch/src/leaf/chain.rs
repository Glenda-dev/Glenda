//! Single-CPU diagnostic only. All four leaf identities must be authenticated
//! together, and no resident endpoint or production CSpace is reachable.
mod rival;
mod shadow;
use super::{Arena, BootInfo, CODE, MAX_IMAGE, STACK_BYTES, TABLE_BYTES, file, log, machine};
use crate::{carrier::call::Root, platform::fail};
use core::sync::atomic::{AtomicPtr, Ordering};
use glenda_core::{
    carrier::call::{Permit, Registration, Route, Session, endpoint},
    cspace::{BUSY, EndpointAccess::Send, EndpointClient, EndpointLease, Space},
    invoke::DENIED,
};
use glenda_module::{Approval, GO_CHAIN, chain::Bound};
use rival::{CONTESTED, PEER};
pub(crate) use rival::{compete, register_contender};
use spin::Mutex;
static CURRENT: AtomicPtr<Chain> = AtomicPtr::new(core::ptr::null_mut());

const COUNT: usize = GO_CHAIN.len();
const SLOT: u64 = MAX_IMAGE / COUNT as u64;
struct Loaded {
    image: glenda_module::Image,
    bound: Bound,
}
static IMAGES: Mutex<Option<[Loaded; COUNT]>> = Mutex::new(None);
const GATE: u64 = 16 << 10; // diagnostic allowance for the trusted Rust adapter
const EXIT: u64 = 16 << 10;
const SEND: u64 = 1 << 10;
const RECV: u64 = 1 << 11;
const DUP: u64 = 2;

pub(super) fn run(
    arena: &Arena,
    boot: &'static BootInfo<'static>,
    approval: &Approval<'_>,
    ram: (u64, u64, u64),
) -> Result<(), &'static str> {
    let mut images = core::array::from_fn(|_| None);
    for ordinal in 0..=COUNT {
        let i = ordinal % COUNT;
        let name = GO_CHAIN[i];
        let peer = ordinal == COUNT;
        let limit = if i == 0 { SLOT / 2 } else { SLOT };
        let module = boot
            .modules()
            .find(|m| m.kind == 1 && m.id == i as u32 + 2)
            .ok_or("chain file")?;
        let offset = if peer { SLOT / 2 } else { i as u64 * SLOT };
        let va = arena.region.va + TABLE_BYTES + STACK_BYTES + offset;
        // SAFETY: Each authenticated PIE owns one disjoint RW/NX subextent
        // while staging. No borrow survives the page table switch.
        let memory = unsafe { core::slice::from_raw_parts_mut(va as *mut u8, limit as usize) };
        let image = approval.load(
            module.id,
            file(boot, module)?,
            boot.machine(),
            CODE + offset,
            memory,
        )?;
        if image.name != name {
            return Err("chain identity");
        }
        let bound = glenda_module::chain::admit(boot.machine(), i, CODE + offset, &image, memory)?;
        if peer {
            require(PEER.lock().replace(Loaded { image, bound }).is_none());
            continue;
        }
        images[i] = Some(Loaded { image, bound });
        log(format_args!("GLENDA:MODULE {name}"));
    }
    require(IMAGES.lock().replace(images.map(Option::unwrap)).is_none());
    let result = shadow::run(|| {
        crate::carrier::call::run(
            boot,
            glenda_core::boot::Memory {
                bytes: TABLE_BYTES,
                ..arena.region
            },
            arena.low,
            ram,
        )
    });
    IMAGES.lock().take();
    PEER.lock().take();
    result
}

pub(crate) fn map(tables: &mut crate::paging::Tables, rival: bool) -> Result<(), &'static str> {
    let specs = IMAGES.lock();
    let images = specs.as_ref().ok_or("missing authenticated chain")?;
    let arena = super::ARENA.get().ok_or("missing arena")?;
    let peer = PEER.lock();
    let peer = peer.as_ref().ok_or("missing contender")?;
    for (i, loaded) in images.iter().enumerate() {
        if rival && i > 1 {
            break;
        }
        let loaded = if rival && i == 0 { peer } else { loaded };
        let image = &loaded.image;
        if image.name != GO_CHAIN[i] {
            return Err("chain order");
        }
        let limit = if i == 0 { SLOT / 2 } else { SLOT };
        let offset = if rival && i == 0 {
            SLOT / 2
        } else {
            i as u64 * SLOT
        };
        arena.map_code(tables, image, offset, limit)?;
    }
    let other = if rival { &images[0] } else { peer };
    if tables
        .lookup(tables.root, other.image.entry)
        .map_err(|_| "peer table")?
        .0
        != 0
    {
        return Err("peer entry visible");
    }
    Ok(())
}

static SERVICES: [Mutex<Option<Service>>; COUNT] = [const { Mutex::new(None) }; COUNT];

// Use the scheduler stack for the cold BindReceiver transaction. No native
// work or guest code runs until all administrative handles are closed.
pub(crate) fn register(root: Root, a: &mut Space<4>) {
    let specs = IMAGES.lock();
    for (i, loaded) in specs.as_ref().unwrap().iter().enumerate() {
        let service = Service::new(root, a, i, loaded.image.entry, loaded.bound);
        if let Some(target) = &service.target {
            SERVICES[i - 1].lock().as_mut().unwrap().session = Some(target.route.session());
        }
        require(SERVICES[i].lock().replace(service).is_none());
    }
}
pub(crate) fn execute(root: Root) {
    let entries = {
        let specs = IMAGES.lock();
        let images = specs.as_ref().unwrap();
        core::array::from_fn(|i| images[i].image.entry)
    };
    exercise(entries, root);
    root.check(root.principal);
}

#[track_caller]
fn require(ok: bool) {
    if !ok {
        log(format_args!(
            "GLENDA:CHAIN_INVARIANT line={}",
            core::panic::Location::caller().line()
        ));
        fail("Go chain invariant")
    }
}

fn principal(root: Root, role: usize) -> u64 {
    if role == 0 {
        root.principal
    } else {
        100 + role as u64
    }
}

struct Target {
    space: Space<4>,
    route: Route,
    back: EndpointClient,
    alias: EndpointClient,
}
struct Service {
    bound: Bound,
    target: Option<Target>,
    send: EndpointClient,
    session: Option<Session>,
}
impl Service {
    fn new(root: Root, a: &mut Space<4>, i: usize, entry: u64, bound: Bound) -> Self {
        let owner = principal(root, i);
        let install = |space: &mut Space<4>| {
            space
                .install(4, endpoint((i + 1) % COUNT), 6, SEND, false)
                .unwrap();
            space.endpoint_client(owner, 4).unwrap()
        };
        if i == 0 {
            return Self {
                bound,
                target: None,
                send: install(a),
                session: None,
            };
        }
        let mut space = Space::new(1);
        let send = install(&mut space);
        space.install(2, endpoint(i), 6, RECV, false).unwrap();
        space.install(3, endpoint(0), 6, SEND | DUP, false).unwrap();
        let alias = space.derive(3, SEND, 0).unwrap();
        let target = Target {
            route: Route::bind(
                &mut crate::platform::INITIAL.lock(),
                a,
                root.principal,
                &mut space,
                Registration {
                    role: i,
                    caller: principal(root, i - 1),
                    sender: SERVICES[i - 1].lock().as_ref().unwrap().send,
                    receiver: owner,
                    thread: root.thread,
                    entry,
                },
            )
            .unwrap(),
            back: space.endpoint_client(owner, 3).unwrap(),
            alias: space.endpoint_client(owner, alias).unwrap(),
            space,
        };
        Self {
            bound,
            target: Some(target),
            send,
            session: None,
        }
    }
    fn with_space<T>(&mut self, root: Root, f: impl FnOnce(&mut Space<4>) -> T) -> T {
        if let Some(target) = self.target.as_mut() {
            f(&mut target.space)
        } else {
            root.space(f)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Normal,
    Cycle,
    Alias,
    Quota,
    Pool,
    Short,
    Exact,
    Denied,
    Revoke,
    Contended,
}

struct Frame {
    caller: usize,
    target: usize,
    send: EndpointLease,
    recv: Permit,
    sp: u64,
    input: u64,
    entered: bool,
}

#[repr(C)]
struct Chain {
    gate: unsafe extern "C" fn(*mut Chain, usize, u64, u64) -> u64,
    services: [Service; COUNT],
    frames: [Option<Frame>; COUNT - 1],
    depth: usize,
    active: [bool; COUNT],
    serial: u64,
    outer_sp: u64,
    samples: u64,
    frame_limit: usize,
    case: Case,
    trace: u64,
    effects: u64,
    busy: u64,
    root: Root,
    interruptions: u64,
    rejected: bool,
}

fn stack_ok(root: Root, sp: u64, lower: u64, local: u64) -> bool {
    let needed = local.checked_add(GATE).and_then(|v| v.checked_add(EXIT));
    sp <= root.top
        && lower >= root.lower
        && sp
            .checked_sub(lower)
            .zip(needed)
            .is_some_and(|(a, n)| a >= n)
}

#[inline(always)]
fn sp() -> u64 {
    let value: u64;
    // SAFETY: Read the live stack pointer without modifying it.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("mov {}, rsp",out(reg)value,options(nomem,nostack,preserves_flags));
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!("mov {}, sp",out(reg)value,options(nomem,nostack,preserves_flags));
        #[cfg(target_arch = "loongarch64")]
        core::arch::asm!("move {}, $sp",out(reg)value,options(nomem,nostack));
        #[cfg(target_arch = "riscv64")]
        core::arch::asm!("mv {}, sp",out(reg)value,options(nomem,nostack));
    }
    value
}

// A read-only borrow is published solely while C spins at its first
// controlled checkpoint. No core lock, CSpace operation or module entry
// may intervene. The IRQ must clear it before the borrow ends.
static FROZEN: AtomicPtr<Chain> = AtomicPtr::new(core::ptr::null_mut());

pub(crate) fn witness() -> (Root, u64) {
    let ptr = FROZEN.load(Ordering::Acquire);
    require(!ptr.is_null() && ptr == CURRENT.load(Ordering::Acquire));
    // SAFETY: The same CPU interrupted the immutable spin region below,
    // and the original carrier stack is mapped again before resumption.
    let state = unsafe { &*ptr };
    require(
        state.depth == 2
            && state.owner() == 2
            && state.case == Case::Normal
            && state.active == [true, true, true, false]
            && state.serial == 2
            && state.trace == 123
            && state.effects == 1
            && state.busy == 0
            && (state.root.lower..state.root.top).contains(&sp()),
    );
    let shared = CONTESTED.try_lock().unwrap();
    for i in 0..2 {
        let f = state.frames[i].as_ref().unwrap();
        let t = if i == 0 {
            shared.as_ref()
        } else {
            state.services[i + 1].target.as_ref()
        }
        .unwrap();
        require(
            f.entered
                && f.caller == i
                && f.target == i + 1
                && f.recv.matches(
                    state.root.thread,
                    state.root.principal,
                    principal(state.root, i),
                    f.send.view().tag,
                    i as u64 + 1,
                )
                && t.route.retained(&t.space, &f.recv)
                && state.services[i].session == Some(t.route.session())
                && f.sp > sp()
                && f.sp < state.root.top,
        );
    }
    (state.root, principal(state.root, 2))
}

pub(crate) fn resume() {
    witness();
    FROZEN.store(core::ptr::null_mut(), Ordering::Release);
}

fn exhaust(state: &Chain) {
    require(
        FROZEN
            .swap(core::ptr::from_ref(state).cast_mut(), Ordering::AcqRel)
            .is_null(),
    );
    while !FROZEN.load(Ordering::Acquire).is_null() {
        core::hint::spin_loop();
    }
}

impl Chain {
    fn owner(&self) -> usize {
        self.depth
            .checked_sub(1)
            .map_or(0, |n| self.frames[n].as_ref().unwrap().target)
    }
    fn unload(&mut self, i: usize) -> Result<(), i64> {
        if let Some(t) = &mut self.services[i].target {
            t.route.withdraw()?;
        }
        if self.active[i] {
            return Err(BUSY);
        }
        self.services[i].session = None;
        Ok(())
    }
    fn check_interrupt(&mut self) {
        // The first subject continues to receive timer replenishments.
        // A real timer IRQ must expire and replenish it before the stack
        // continues. Never arm, mask or acknowledge an interrupt here.
        let before = crate::preempt::replenishments();
        let start = machine::ticks();
        let saved = sp();
        while crate::preempt::replenishments() == before {
            require(machine::ticks().wrapping_sub(start) < self.root.hz);
            core::hint::spin_loop();
        }
        require(
            sp() == saved
                && self.depth == 2
                && self.owner() == 2
                && self.active == [true, true, true, false],
        );
        for (i, frame) in self.frames.iter().take(2).enumerate() {
            let frame = frame.as_ref().unwrap();
            require(
                frame.entered
                    && frame.caller == i
                    && frame.target == i + 1
                    && frame.sp > saved
                    && frame.recv.endpoint() == endpoint(i + 1)
                    && frame.send.view().oid == endpoint(i + 1),
            );
        }
        self.root.check(principal(self.root, 2));
        if self.case == Case::Normal {
            self.publish_b();
            exhaust(self);
            self.recover_b();
            require(sp() == saved);
            self.root.check(principal(self.root, 2));
            log(format_args!(
                "GLENDA:CHAIN_RESUME depth=3 frames=2 returned=1"
            ));
        }
        self.interruptions += 1;
    }

    fn observe(&mut self, role: usize, input: u64, stack: u64) -> u64 {
        if self.depth > 0 {
            use glenda_core::invoke::{INVOKE, Reply, SELF};
            require(
                machine::invoke(self.root.gateway, INVOKE, SELF, 1, [0; 4]) == Reply::error(DENIED),
            );
            let f = self.frames[self.depth - 1].as_mut().unwrap();
            require(
                !f.entered
                    && f.input == input
                    && f.sp > stack
                    && f.caller + 1 == role
                    && f.send.view().oid == endpoint(role)
                    && f.recv.endpoint() == endpoint(role)
                    && f.send.view().tag == 0
                    && f.recv.matches(
                        self.root.thread,
                        self.root.principal,
                        principal(self.root, f.caller),
                        f.send.view().tag,
                        self.serial,
                    ),
            );
            f.entered = true;
        }
        self.trace = self.trace * 10 + role as u64 + 1;
        if role == 1 {
            self.effects += 1;
        }
        if role == 2 {
            if self.busy == 0 && self.case != Case::Revoke {
                self.check_interrupt();
            }
            require(self.unload(1) == Err(BUSY));
            self.busy += 1;
        }
        role as u64 + 1
    }
    fn admit(&mut self, from: usize, input: u64, stack: u64) -> Option<u64> {
        require(from < COUNT - 1 && !self.rejected);
        let case = if from == 1 { self.case } else { Case::Normal };
        let target = if matches!(case, Case::Alias | Case::Cycle) {
            0
        } else {
            from + 1
        };
        let local = self.services[target].bound.peak();
        let floor = match case {
            Case::Short => stack
                .checked_sub(local + GATE + EXIT - 1)?
                .max(self.root.lower),
            Case::Exact => stack.checked_sub(local + GATE + EXIT)?.max(self.root.lower),
            _ => self.root.lower,
        };
        let client = match case {
            Case::Denied => self.services[0].send,
            Case::Cycle => self.services[from].target.as_ref().unwrap().back,
            Case::Alias => self.services[from].target.as_ref().unwrap().alias,
            _ => self.services[from].send,
        };
        let oid = endpoint(target);
        let send = self.services[from].with_space(self.root, |space| {
            space.admit_endpoint(principal(self.root, from), &client, oid, Send)
        });
        if case == Case::Denied {
            require(send.err() == Some(DENIED));
            return None;
        }
        let send = send.unwrap();
        // A use lease reserves only the capability. A synchronous frame
        // is committed after all per-target checks, never on a rejected hop.
        if self.active[target]
            || self.depth >= self.frame_limit
            || !stack_ok(self.root, stack, floor, local)
        {
            self.services[from]
                .with_space(self.root, |s| s.complete_endpoint(&send))
                .unwrap();
            return None;
        }
        let session = self.services[from].session.unwrap();
        let receiver = self.services[target].target.as_mut().unwrap();
        let next = self.serial.checked_add(1).unwrap();
        let admitted = receiver.route.enter(
            &mut receiver.space,
            &send,
            principal(self.root, from),
            self.root.thread,
            session,
            next,
        );
        if case == Case::Quota || (from == 0 && self.case == Case::Contended) {
            require(admitted.err() == Some(BUSY));
            if self.case == Case::Contended {
                // Count only a rejection by the actual bound route, never
                // an earlier stack, cycle or frame-capacity refusal.
                self.busy += 1;
            }
            self.services[from]
                .with_space(self.root, |s| s.complete_endpoint(&send))
                .unwrap();
            return None;
        }
        let (recv, entry) = admitted.unwrap();
        self.serial = next;
        self.frames[self.depth] = Some(Frame {
            caller: from,
            target,
            send,
            recv,
            sp: stack,
            input,
            entered: false,
        });
        self.depth += 1;
        self.active[target] = true;
        self.root
            .switch(principal(self.root, from), principal(self.root, target));
        Some(entry)
    }

    fn finish(&mut self, from: usize) {
        self.depth -= 1;
        let frame = self.frames[self.depth].take().unwrap();
        require(frame.entered && frame.caller == from && self.owner() == from);
        self.root.switch(
            principal(self.root, frame.target),
            principal(self.root, from),
        );
        let t = self.services[frame.target].target.as_mut().unwrap();
        t.route.finish(&mut t.space, frame.recv).unwrap();
        self.services[from]
            .with_space(self.root, |s| s.complete_endpoint(&frame.send))
            .unwrap();
        self.active[frame.target] = false;
        self.trace = self.trace * 10 + from as u64 + 1;
    }
}

// SAFETY: The approved bridge supplies the same four C ABI arguments on
// all entries. Preserve the original link and capture SP in argument five
// before the Rust adapter has any prologue or local stack allocation.
#[unsafe(naked)]
unsafe extern "C" fn gate(_ptr: *mut Chain, _role: usize, _method: u64, _value: u64) -> u64 {
    #[cfg(target_arch = "aarch64")]
    core::arch::naked_asm!("mov x4, sp", "b {}", sym checked_gate);
    #[cfg(target_arch = "loongarch64")]
    core::arch::naked_asm!("move $a4, $sp","b {}",sym checked_gate);
    #[cfg(target_arch = "riscv64")]
    core::arch::naked_asm!("mv a4, sp", "tail {}", sym checked_gate);
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!("mov r8, rsp", "jmp {}", sym checked_gate);
}

extern "C" fn checked_gate(
    ptr: *mut Chain,
    role: usize,
    method: u64,
    value: u64,
    incoming: u64,
) -> u64 {
    let stack = sp();
    require(!ptr.is_null() && ptr == CURRENT.load(Ordering::Acquire));
    // SAFETY: The trusted bridge passes the same root carrier at every hop.
    // Each exclusive borrow ends before calling through to the next module.
    let state = unsafe { &mut *ptr };
    require((state.root.lower..state.root.top).contains(&stack) && state.owner() == role);
    state.root.check(principal(state.root, role));
    let before = if role == 0 {
        state.outer_sp
    } else {
        state.frames[role - 1].as_ref().unwrap().sp
    };
    let bound = state.services[role].bound;
    // Only B's first call retains the Go frame. Its second call and
    // A/C's sole call tail-branch after restoring the handler stack.
    let expected = match method {
        0 => bound.body(),
        1 if role == 1 && state.trace == 12 => bound.body(),
        1..=3 => bound.direct(),
        _ => fail("Step method"),
    };
    require(
        before.is_multiple_of(16)
            && before.checked_sub(incoming) == Some(expected)
            && expected <= bound.peak()
            && stack <= incoming,
    );
    state.samples += 1;
    if method == 2 {
        shadow::enter(state.root, role, value, stack);
        return 1;
    }
    if method == 3 {
        shadow::exit(role, value);
        return 1;
    }
    if method == 0 {
        let result = state.observe(role, value, stack);
        shadow::body(role);
        if role == 3 && state.case == Case::Revoke {
            require(
                state.trace == 1234
                    && state.effects == 1
                    && state.depth == 3
                    && state.active == [true; COUNT]
                    && state.serial == 19,
            );
            for i in 1..COUNT {
                require(state.unload(i) == Err(BUSY));
            }
            crate::carrier::call::revoke(state.root, principal(state.root, role));
        }
        return result;
    }
    require(method == 1);
    let Some(entry) = state.admit(role, value, stack) else {
        state.rejected = true;
        return 0;
    };
    // SAFETY: Only authenticated RX entries in the same temporary root can
    // be selected. Reuse the live guarded stack, including all ancestors.
    let call = unsafe { core::mem::transmute::<u64, extern "C" fn(*mut Chain, u64) -> u64>(entry) };
    let result = call(ptr, value);
    // SAFETY: The nested call and all its borrows have returned.
    unsafe { &mut *ptr }.finish(role);
    result
}

fn exercise(entries: [u64; COUNT], root: Root) {
    let mut state = Chain {
        gate,
        root,
        interruptions: 0,
        services: core::array::from_fn(|i| SERVICES[i].lock().take().unwrap()),
        frames: core::array::from_fn(|_| None),
        depth: 0,
        active: [false; COUNT],
        serial: 0,
        outer_sp: sp(),
        samples: 0,
        frame_limit: COUNT - 1,
        case: Case::Normal,
        trace: 0,
        effects: 0,
        busy: 0,
        rejected: false,
    };
    require(!stack_ok(root, root.top, root.lower, u64::MAX));
    require(stack_ok(
        root,
        state.outer_sp,
        root.lower,
        state.services[0].bound.peak(),
    ));
    for case in [
        Case::Normal,
        Case::Cycle,
        Case::Alias,
        Case::Quota,
        Case::Pool,
        Case::Short,
        Case::Denied,
        Case::Exact,
    ] {
        state.case = case;
        state.frame_limit = if case == Case::Pool {
            1
        } else {
            state.frames.len()
        };
        state.services[2]
            .target
            .as_mut()
            .unwrap()
            .route
            .capacity(case != Case::Quota);
        if case == Case::Exact {
            for s in &mut state.services {
                s.send.evict();
                if let Some(t) = s.target.as_mut() {
                    t.route.evict();
                }
            }
        }
        state.active[0] = true;
        state.trace = 0;
        state.effects = 0;
        state.busy = 0;
        state.rejected = false;
        // SAFETY: A's approved entry already runs on its 040A stack.
        let outer = unsafe {
            core::mem::transmute::<u64, extern "C" fn(*mut Chain, u64) -> u64>(entries[0])
        };
        let ptr = &raw mut state;
        require(CURRENT.swap(ptr, Ordering::AcqRel).is_null());
        let reply = outer(ptr, 1);
        require(CURRENT.swap(core::ptr::null_mut(), Ordering::AcqRel) == ptr);
        root.check(root.principal);
        state.active[0] = false;
        require(
            state.effects == 1
                && state.depth == 0
                && state.frames.iter().all(Option::is_none)
                && state.active == [false; COUNT],
        );
        if case == Case::Normal {
            state.publish_b();
            crate::carrier::call::yield_route(false);
            state.recover_b();
            root.check(root.principal);
        }
        if matches!(case, Case::Normal | Case::Exact) {
            require(
                reply == 18 && state.trace == 12343234321 && state.busy == 2 && !state.rejected,
            );
        } else {
            require(reply == 0 && state.trace == 121 && state.busy == 0 && state.rejected);
        }
    }
    require(state.interruptions == 2 && state.serial == 16);
    log(format_args!(
        "GLENDA:CHAIN_IRQ subject=carrier depth=3 continued={}",
        state.interruptions
    ));
    log(format_args!(
        "GLENDA:CHAIN_ROOT carriers=2 tls=2 grants=5 private=denied"
    ));
    log(format_args!(
        "GLENDA:CHAIN_CALL trace=12343234321 reply=18 busy=2"
    ));
    log(format_args!(
        "GLENDA:CHAIN_DENY cycle=1 alias=1 quota=1 pool=1 short=1 foreign=1 replay=0"
    ));

    state.case = Case::Revoke;
    state.active[0] = true;
    state.trace = 0;
    state.effects = 0;
    state.busy = 0;
    // The management record must outlive the stack it is about to revoke.
    // Only this CPU can borrow it, either in gate or after quiescence.
    let ptr = {
        let mut record = RETIRING.lock();
        require(record.is_none());
        core::ptr::from_mut(record.insert(state))
    };
    require(CURRENT.swap(ptr, Ordering::AcqRel).is_null());
    // SAFETY: Same signed A entry. No C or Go frame may return from D.
    let outer =
        unsafe { core::mem::transmute::<u64, extern "C" fn(*mut Chain, u64) -> u64>(entries[0]) };
    outer(ptr, 1);
    fail("revoked chain returned")
}

static RETIRING: Mutex<Option<Chain>> = Mutex::new(None);

/// Called only by Backend::drain after quiescence and before stack wipe.
/// Leave any inconsistent record sealed for quarantine. Never attempt
/// to unwind the abandoned C/Go stack or write into a service window.
pub(crate) fn retire(old: glenda_core::carrier::Instance, root: &mut Space<4>) -> Result<(), i64> {
    use glenda_core::{cspace::STALE, invoke::Reply};
    let mut slot = RETIRING.lock();
    let state = slot.as_mut().ok_or(STALE)?;
    let ptr = CURRENT.swap(core::ptr::null_mut(), Ordering::AcqRel);
    if ptr != core::ptr::from_mut(state)
        || !FROZEN.load(Ordering::Acquire).is_null()
        || state.case != Case::Revoke
        || state.depth != 3
        || state.trace != 1234
        || state.effects != 1
        || state.serial != 19
        || state.active != [true; COUNT]
        || old.seq != state.root.thread.seq + 8
    {
        return Err(STALE);
    }
    let mut order = 0;
    let mut unknown = 0;
    while state.depth > 0 {
        let role = state.depth;
        let frame = state.frames[role - 1].take().ok_or(STALE)?;
        let serial = 16 + role as u64;
        if !frame.entered
            || frame.caller != role - 1
            || frame.target != role
            || !frame.recv.matches(
                state.root.thread,
                state.root.principal,
                principal(state.root, frame.caller),
                frame.send.view().tag,
                serial,
            )
        {
            return Err(STALE);
        }
        let t = state.services[role].target.as_mut().ok_or(STALE)?;
        t.route.abandon(&mut t.space, frame.recv, old)?;
        if t.route.take_unknown(serial)? != Reply::error(-20)
            || t.route.take_unknown(serial) != Err(STALE)
            || t.route.withdraw() != Err(STALE)
        {
            return Err(STALE);
        }
        unknown += 1;
        t.space.close(2)?;
        let source = if frame.caller == 0 {
            &mut *root
        } else {
            &mut state.services[frame.caller]
                .target
                .as_mut()
                .ok_or(STALE)?
                .space
        };
        source.complete_endpoint(&frame.send)?;
        source.close(4)?;
        state.active[role] = false;
        state.depth -= 1;
        order = order * 10 + role + 1;
    }
    if order != 432 || unknown != 3 || state.active != [true, false, false, false] {
        return Err(STALE);
    }
    shadow::revoke();
    require(state.samples == 105);
    let [a, b, c, d] = state.services.each_ref().map(|s| s.bound.peak());
    log(format_args!(
        "GLENDA:CHAIN_STACK review=1 bytes={a},{b},{c},{d} samples={}",
        state.samples
    ));
    slot.take();
    log(format_args!(
        "GLENDA:CHAIN_REVOKE order={order} unknown={unknown} effects=1 replay=0"
    ));
    log(format_args!(
        "GLENDA:CHAIN_BIND routes=3 calls=20 withdrawn=3"
    ));
    Ok(())
}
