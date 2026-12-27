//! Two unprivileged ABI 1 programs, with disjoint address spaces, stacks,
//! windows and capability tables. Only the immutable code pages are shared.
//! The boot CPU switches between saved user continuations. Kernel stacks
//! never contain a live service frame.

use crate::{
    machine,
    paging::{PAGE, Tables, USER},
    platform::{fail, log},
};
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering, fence};
use glenda_core::{
    boot::BootInfo,
    cspace::Space,
    invoke::{INVOKE, Reply, Request, UserRole},
    ipc::{
        Control, Record,
        native::{CALL_FEATURE, CAPACITY, Dispatch, Execution, Pair, RECEIVE_HANDLE, Window},
    },
};
use spin::{Mutex, MutexGuard, Once};

const CODE: u64 = 0x1_0000;
const CODE_BYTES: u64 = 2 * PAGE;
pub const RX: u64 = 0x2_0000;
const TX: u64 = 0x2_1000;
const STACK: u64 = 0x3_0000;
pub const TIMER_PAGE: u64 = 0x4_0000;

#[cfg(feature = "native-bench")]
mod bench;
#[cfg(feature = "native-bench")]
pub const ROUNDS: usize = bench::ROUNDS;
#[cfg(not(feature = "native-bench"))]
pub const ROUNDS: usize = 0;

struct Mapping {
    root: u64,
    rx: u64,
    tx: u64,
}

impl Mapping {
    fn prepare(
        boot: BootInfo<'_>,
        tables: &mut Tables,
        code: u64,
        role: UserRole,
    ) -> Result<Self, &'static str> {
        let root = tables.private_root()?;
        let stack = tables.allocate()?;
        let tx = tables.allocate()?;
        let rx = tables.allocate()?;
        tables.map(root, CODE, code, CODE_BYTES, USER | 5, 0)?;
        tables.map(root, STACK, stack, PAGE, USER | 3, 0)?;
        tables.map(root, TX, tx, PAGE, USER | 3, 0)?;
        tables.map(root, RX, rx, PAGE, USER | 1, 0)?;
        let rx = tables.page_va(rx)?;
        // SAFETY: This is a fresh page. No user mapping has been activated.
        let output = unsafe { &mut *(rx as *mut [u8; PAGE as usize]) };
        boot.initialize_user_rx(output, TX, RX, role)
            .map_err(|_| "user RX")?;
        Ok(Self {
            root,
            rx,
            tx: tables.page_va(tx)?,
        })
    }

    fn publish(&mut self, pair: &Pair<'_>, previous_tail: u64) {
        let (head, ack, tail, event) = pair.cursors();
        for seq in previous_tail..tail {
            let entry = pair.completion(seq).unwrap_or_else(|| fail("CQ gap"));
            let index = (seq as usize) & (CAPACITY - 1);
            // SAFETY: The endpoint gate reserves this CQ slot until ack.
            // Sibling CPUs can read the pinned RO page. Transfer the record
            // through aligned words before release-publishing the tail.
            let record = Aligned(*entry);
            unsafe {
                crate::usercopy::fragment(
                    record.0.as_ptr(),
                    (self.rx as *mut u8).add(2048 + index * 128),
                    record.0.len(),
                );
            }
        }
        for (offset, value) in [(64, head), (72, ack), (128, tail), (192, event)] {
            // SAFETY: Page-aligned, exclusively published 64-bit fields
            // disjoint from Control and CQ. The user consumes with acquire.
            unsafe { AtomicU64::from_ptr((self.rx + offset) as *mut u64) }
                .store(value, Ordering::Release);
        }
    }
}

// Both ends must be aligned for fragment to transfer 64-bit words.
// A record may still contain a mixture of writes. Validate only the copy.
#[repr(align(8))]
struct Aligned<const N: usize>([u8; N]);

impl Mapping {
    fn snapshot<const N: usize>(&self, offset: usize) -> [u8; N] {
        assert!(N <= PAGE as usize && offset <= PAGE as usize - N);
        let mut local = Aligned([0; N]);
        // SAFETY: TX stays pinned under the endpoint gate. The local
        // destination is disjoint and accepts arbitrary input bytes.
        unsafe {
            crate::usercopy::fragment((self.tx as *const u8).add(offset), local.0.as_mut_ptr(), N);
        }
        local.0
    }
}

impl Window for Mapping {
    fn sqe(&self, slot: usize) -> Record {
        assert!(slot < CAPACITY);
        self.snapshot(2048 + slot * 128)
    }

    fn input(&self) -> Control {
        self.snapshot(1024)
    }

    fn output(&mut self) -> &mut Control {
        // SAFETY: The owning thread is stopped. Its only user alias is RO.
        // The unique borrow of this mapping excludes concurrent writers.
        unsafe { &mut *((self.rx + 1024) as *mut Control) }
    }
}

struct Saved {
    registers: [u64; 32],
    pc: u64,
    extra: machine::UserState,
}

pub(crate) mod application;
mod schedule;
use schedule::Schedule;

struct Test {
    boot: BootInfo<'static>,
    schedule: Mutex<Schedule>,
    kernel_sp: u64,
    timer: &'static AtomicU64,
    receiver_timer: &'static AtomicU64,
    deadline: AtomicU64,
    faults: AtomicU8,
}

static TEST: Once<Test> = Once::new();

unsafe extern "C" {
    fn glenda_user_fixture();
    fn glenda_receiver_fixture();
    fn glenda_user_write_rx();
    fn glenda_user_read_kernel();
}

pub fn prepare(boot: BootInfo<'static>, tables: &mut Tables) -> Result<(), &'static str> {
    if boot.window_bytes() != PAGE || 1usize << boot.order() != CAPACITY {
        return Err("user IPC geometry");
    }
    let code = boot.image_pa() + (glenda_user_fixture as *const () as u64 - boot.image_va());
    let sender = Mapping::prepare(boot, tables, code, UserRole::Sender)?;
    let receiver = Mapping::prepare(boot, tables, code, UserRole::Receiver)?;
    let mut timer_page = |root| {
        let pa = tables.allocate()?;
        tables.map(root, TIMER_PAGE, pa, PAGE, USER | 1, 0)?;
        // SAFETY: A reserved zeroed page, written only by the local timer
        // handler. Each subject has its own, read-only user alias.
        Ok::<_, &'static str>(unsafe { AtomicU64::from_ptr(tables.page_va(pa)? as *mut u64) })
    };
    let timer = timer_page(sender.root)?;
    let receiver_timer = timer_page(receiver.root)?;
    let kernel_sp = boot
        .cpus()
        .find(|c| c.flags == 3)
        .ok_or("boot CPU")?
        .stack_top;
    // Transfer this boot-lifetime storage exactly once. No further attempt
    // to take the lock can succeed. The schedule owns both mutable borrows.
    static STORAGE: Mutex<(Space<16>, u64)> = Mutex::new((Space::new(1), 0));
    let (space, replies) = MutexGuard::leak(STORAGE.try_lock().ok_or("duplicate user storage")?);
    *space = UserRole::Sender.space().map_err(|_| "user CSpace")?;
    let pair = Pair::new(space, replies).map_err(|_| "user endpoint")?;
    TEST.call_once(|| Test {
        boot,
        schedule: Mutex::new(Schedule::new(sender, receiver, pair)),
        kernel_sp,
        timer,
        receiver_timer,
        deadline: AtomicU64::new(0),
        faults: AtomicU8::new(0),
    });
    Ok(())
}

pub fn enter() -> ! {
    let test = TEST.get().expect("missing native users");
    crate::preempt::finish();
    let root = test.schedule.lock().start(&test.boot);
    machine::enter_user(root, CODE, STACK + PAGE, test.kernel_sp, [0x42, 0, 0, RX])
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn glenda_user_dispatch(regs: &mut [u64; 32], cause: u64, pc: u64) -> u64 {
    let thread = TEST.get().expect("unexpected user trap");
    if !(CODE..CODE + CODE_BYTES).contains(&pc) || regs[machine::USER_SP] != STACK + PAGE {
        fail("invalid fixture state");
    }
    if cause == machine::TIMER_CAUSE {
        let mut schedule = thread.schedule.lock();
        let now = schedule.acknowledge();
        if thread.timer.load(Ordering::Acquire) == 0 {
            let deadline = thread.deadline.load(Ordering::Acquire);
            if deadline == 0 {
                fail("unarmed timer");
            }
            if now < deadline {
                schedule.arm(&thread.boot, Some(deadline));
                return pc;
            }
            thread.timer.store(1, Ordering::Release);
            log(format_args!("GLENDA:TIMER"));
            schedule.arm(&thread.boot, None);
            return pc;
        }
        return schedule.interrupt(thread, regs, pc, now);
    }
    // Only these two fixed-width instructions in the resident test fixture
    // can resume after a fault. A normal thread needs an exception handler.
    let original = glenda_user_fixture as *const () as u64 + (pc - CODE);
    let faults = thread.faults.load(Ordering::Relaxed);
    if (original == glenda_user_write_rx as *const () as u64
        && faults == 0
        && machine::permission_fault(cause, RX, true))
        || (original == glenda_user_read_kernel as *const () as u64
            && faults == 1
            && machine::permission_fault(cause, crate::platform::BASE, false))
    {
        thread.faults.store(faults + 1, Ordering::Relaxed);
        if faults == 1 {
            log(format_args!("GLENDA:ISOLATION"));
        }
        return pc + 4;
    }
    let Some(next) = machine::continuation(cause, pc) else {
        log(format_args!("user cause={cause:#x} pc={pc:#x}"));
        fail("unexpected user trap");
    };
    if !(CODE..CODE + CODE_BYTES).contains(&next) {
        fail("unsafe user return");
    }
    let [h, method, a, b, c, d] = machine::INPUTS;
    let req = Request {
        number: regs[machine::NUMBER],
        handle: regs[h],
        method: regs[method],
        args: [regs[a], regs[b], regs[c], regs[d]],
    };
    let mut schedule = thread.schedule.lock();
    let role = schedule.current();
    if req.number == INVOKE && req.method == 0x526 && schedule.pair.is_self(role, req.handle) {
        if req.args != [0; 4] || thread.timer.load(Ordering::Acquire) != 1 || faults != 2 {
            log(format_args!("user exit {role:?} args={:?}", req.args));
            fail("user ABI assertion");
        }
        return schedule.exit(thread, regs);
    }
    let (pc, success) = schedule.invoke(thread, regs, next, req);
    // The fixture issues Query, spins in user mode and checks the read-only
    // completion word. Triggering the interrupt cannot depend on a new call.
    if req.method == 1 && success && thread.deadline.load(Ordering::Relaxed) == 0 {
        let ticks = thread.boot.clock_hz().div_ceil(1000);
        let deadline = machine::ticks()
            .checked_add(ticks)
            .unwrap_or_else(|| fail("timer overflow"));
        thread.deadline.store(deadline, Ordering::Release);
        schedule.arm(&thread.boot, Some(deadline));
    }
    pc
}
