//! Single-CPU diagnostic only. All four leaf identities must be authenticated
//! together, and no resident endpoint or production CSpace is reachable.
use super::{
    Arena, BootInfo, CODE, MAX_IMAGE, STACK, STACK_BYTES, TABLE_BYTES, file, glenda_leaf_call, log,
    machine,
};
use crate::platform::fail;
use glenda_core::{
    cspace::{
        BUSY,
        EndpointAccess::{Receive, Send},
        EndpointClient, EndpointLease, Space,
    },
    invoke::DENIED,
};
use glenda_module::{Approval, GO_CHAIN};

const COUNT: usize = GO_CHAIN.len();
const SLOT: u64 = MAX_IMAGE / COUNT as u64;
const TOP: u64 = STACK + STACK_BYTES;
const LOCAL: u64 = 256; // compiler stack-size sections for all three leaf functions
const GATE: u64 = 16 << 10; // diagnostic allowance for the trusted Rust adapter
const EXIT: u64 = 16 << 10;
const SEND: u64 = 1 << 10;
const RECV: u64 = 1 << 11;
const DUP: u64 = 2;

pub(super) fn run(
    arena: &Arena,
    boot: &BootInfo<'_>,
    approval: &Approval<'_>,
) -> Result<(), &'static str> {
    let mut tables = arena.tables(boot, false)?;
    let mut entries = [0; COUNT];
    for (i, name) in GO_CHAIN.into_iter().enumerate() {
        let module = boot
            .modules()
            .find(|m| m.kind == 1 && m.id == i as u32 + 2)
            .ok_or("chain file")?;
        let offset = i as u64 * SLOT;
        let va = arena.region.va + TABLE_BYTES + STACK_BYTES + offset;
        // SAFETY: Each authenticated PIE owns one disjoint RW/NX subextent
        // while staging. No borrow survives the page table switch.
        let memory = unsafe { core::slice::from_raw_parts_mut(va as *mut u8, SLOT as usize) };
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
        arena.map_code(&mut tables, &image, offset, SLOT)?;
        entries[i] = image.entry;
        log(format_args!("GLENDA:MODULE {name}"));
    }
    machine::activate(tables.root, tables.low);
    exercise(entries, boot.clock_hz());
    let active = machine::root();
    machine::activate(arena.root, arena.low);
    if active != tables.root || machine::root() != arena.root {
        return Err("chain root");
    }
    Ok(())
}

fn require(ok: bool) {
    if !ok {
        fail("Go chain invariant")
    }
}

fn principal(role: usize) -> u64 {
    100 + role as u64
}
fn endpoint(role: usize) -> u64 {
    200 + role as u64
}

struct Service {
    space: Space<4>,
    send: EndpointClient,
    receive: EndpointClient,
    back: EndpointClient,
    alias: EndpointClient,
    entry: u64,
}

impl Service {
    fn new(i: usize, entry: u64) -> Self {
        let mut space = Space::new(1);
        // Same numeric H in every CSpace. The verified directory fixes the
        // successor; the caller cannot supply a destination or a principal.
        space
            .install(1, endpoint((i + 1) % COUNT), 6, SEND, false)
            .unwrap();
        space.install(2, endpoint(i), 6, RECV, false).unwrap();
        space.install(3, endpoint(0), 6, SEND | DUP, false).unwrap();
        let alias = space.derive(3, SEND, 0).unwrap();
        let owner = principal(i);
        Self {
            send: space.endpoint_client(owner, 1).unwrap(),
            receive: space.endpoint_client(owner, 2).unwrap(),
            back: space.endpoint_client(owner, 3).unwrap(),
            alias: space.endpoint_client(owner, alias).unwrap(),
            space,
            entry,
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
}

struct Frame {
    caller: usize,
    target: usize,
    send: EndpointLease,
    recv: EndpointLease,
    sp: u64,
    input: u64,
    entered: bool,
}

#[repr(C)]
struct Chain {
    gate: extern "C" fn(*mut Chain, usize, u64, u64) -> u64,
    services: [Service; COUNT],
    frames: [Option<Frame>; COUNT - 1],
    depth: usize,
    active: [bool; COUNT],
    credits: [u8; COUNT],
    frame_limit: usize,
    case: Case,
    trace: u64,
    effects: u64,
    busy: u64,
    clock_hz: u64,
    interruptions: u64,
    rejected: bool,
}

fn stack_ok(sp: u64, lower: u64, local: u64) -> bool {
    let needed = local.checked_add(GATE).and_then(|v| v.checked_add(EXIT));
    sp <= TOP
        && lower >= STACK
        && sp
            .checked_sub(lower)
            .zip(needed)
            .is_some_and(|(a, n)| a >= n)
}

fn sp() -> u64 {
    let value: u64;
    // SAFETY: Read the live stack pointer without modifying it.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("mov {}, rsp",out(reg)value,options(nomem,nostack,preserves_flags));
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!("mov {}, sp",out(reg)value,options(nomem,nostack,preserves_flags));
        #[cfg(target_arch = "riscv64")]
        core::arch::asm!("mv {}, sp",out(reg)value,options(nomem,nostack));
    }
    value
}

impl Chain {
    fn owner(&self) -> usize {
        self.depth
            .checked_sub(1)
            .map_or(0, |n| self.frames[n].as_ref().unwrap().target)
    }
    fn unload(&mut self, i: usize) -> Result<(), i64> {
        if self.active[i] {
            return Err(BUSY);
        }
        self.services[i].entry = 0;
        Ok(())
    }
    fn check_interrupt(&mut self) {
        // The diagnostic runs inside the first subject's existing budget.
        // A real timer IRQ must expire and replenish it before the stack
        // continues. Never arm, mask or acknowledge an interrupt here.
        let before = crate::preempt::replenishments();
        let start = machine::ticks();
        let saved = sp();
        while crate::preempt::replenishments() == before {
            require(machine::ticks().wrapping_sub(start) < self.clock_hz);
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
                    && frame.recv.view().oid == endpoint(i + 1)
                    && frame.send.view().oid == endpoint(i + 1),
            );
        }
        self.interruptions += 1;
    }

    fn observe(&mut self, role: usize, input: u64, stack: u64) -> u64 {
        if self.depth > 0 {
            let f = self.frames[self.depth - 1].as_mut().unwrap();
            require(
                !f.entered
                    && f.input == input
                    && f.sp > stack
                    && f.caller + 1 == role
                    && f.send.view().oid == endpoint(role)
                    && f.recv.view().oid == endpoint(role)
                    && f.send.view().tag == 0,
            );
            f.entered = true;
        }
        self.trace = self.trace * 10 + role as u64 + 1;
        if role == 1 {
            self.effects += 1;
        }
        if role == 2 {
            if self.busy == 0 {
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
        let floor = match case {
            Case::Short => stack.checked_sub(LOCAL + GATE + EXIT - 1)?.max(STACK),
            Case::Exact => stack.checked_sub(LOCAL + GATE + EXIT)?.max(STACK),
            _ => STACK,
        };
        let client = match case {
            Case::Denied => self.services[0].send,
            Case::Cycle => self.services[from].back,
            Case::Alias => self.services[from].alias,
            _ => self.services[from].send,
        };
        let oid = endpoint(target);
        let send = self.services[from]
            .space
            .admit_endpoint(principal(from), &client, oid, Send);
        if case == Case::Denied {
            require(send.err() == Some(DENIED));
            return None;
        }
        let send = send.unwrap();
        // A use lease reserves only the capability. A synchronous frame
        // is committed after all per-target checks, never on a rejected hop.
        if self.active[target]
            || self.credits[target] == 0
            || self.depth >= self.frame_limit
            || !stack_ok(stack, floor, LOCAL)
        {
            self.services[from].space.complete_endpoint(&send).unwrap();
            return None;
        }
        let receiver = &mut self.services[target];
        let recv = receiver
            .space
            .admit_endpoint(principal(target), &receiver.receive, oid, Receive)
            .unwrap();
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
        self.credits[target] -= 1;
        Some(receiver.entry)
    }

    fn finish(&mut self, from: usize) {
        self.depth -= 1;
        let frame = self.frames[self.depth].take().unwrap();
        require(frame.entered && frame.caller == from && self.owner() == from);
        self.services[frame.target]
            .space
            .complete_endpoint(&frame.recv)
            .unwrap();
        self.services[from]
            .space
            .complete_endpoint(&frame.send)
            .unwrap();
        self.active[frame.target] = false;
        self.credits[frame.target] += 1;
        self.trace = self.trace * 10 + from as u64 + 1;
    }
}

extern "C" fn gate(ptr: *mut Chain, role: usize, method: u64, value: u64) -> u64 {
    let stack = sp();
    // SAFETY: The trusted bridge passes the same root carrier at every hop.
    // Each exclusive borrow ends before calling through to the next module.
    let state = unsafe { &mut *ptr };
    require((STACK..TOP).contains(&stack) && state.owner() == role);
    if method == 0 {
        return state.observe(role, value, stack);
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

fn exercise(entries: [u64; COUNT], clock_hz: u64) {
    let mut state = Chain {
        gate,
        clock_hz,
        interruptions: 0,
        services: core::array::from_fn(|i| Service::new(i, entries[i])),
        frames: core::array::from_fn(|_| None),
        depth: 0,
        active: [false; COUNT],
        credits: [1; COUNT],
        frame_limit: COUNT - 1,
        case: Case::Normal,
        trace: 0,
        effects: 0,
        busy: 0,
        rejected: false,
    };
    require(!stack_ok(TOP, STACK, u64::MAX));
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
        if case == Case::Quota {
            state.credits[2] -= 1;
        }
        if case == Case::Exact {
            for s in &mut state.services {
                s.send.evict();
                s.receive.evict();
            }
        }
        state.active[0] = true;
        state.trace = 0;
        state.effects = 0;
        state.busy = 0;
        state.rejected = false;
        // SAFETY: Only the outermost entry switches to the guarded stack.
        let reply = unsafe { glenda_leaf_call(entries[0], TOP, (&raw mut state).addr() as u64, 1) };
        state.active[0] = false;
        if case == Case::Quota {
            state.credits[2] += 1;
        }
        require(state.credits == [1; COUNT]);
        require(
            state.effects == 1
                && state.depth == 0
                && state.frames.iter().all(Option::is_none)
                && state.active == [false; COUNT],
        );
        if matches!(case, Case::Normal | Case::Exact) {
            require(
                reply == 18 && state.trace == 12343234321 && state.busy == 2 && !state.rejected,
            );
        } else {
            require(reply == 0 && state.trace == 121 && state.busy == 0 && state.rejected);
        }
    }
    require(state.interruptions == 2);
    log(format_args!(
        "GLENDA:CHAIN_IRQ subject=first depth=3 continued={}",
        state.interruptions
    ));
    for i in (0..COUNT).rev() {
        state.unload(i).unwrap();
    }
    log(format_args!(
        "GLENDA:CHAIN_CALL trace=12343234321 reply=18 busy=2"
    ));
    log(format_args!(
        "GLENDA:CHAIN_DENY cycle=1 alias=1 quota=1 pool=1 short=1 foreign=1 replay=0"
    ));
}
