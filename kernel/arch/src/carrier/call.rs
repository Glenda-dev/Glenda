//! The boot chain uses two separately authorized 040A carriers. Each nested hop retains
//! the original thread, IPC windows, CPU, TLS, stack and execution grant.
use super::*;
use glenda_core::cspace::Space;

#[derive(Clone, Copy)]
pub(crate) struct Root {
    pub thread: Instance,
    pub principal: u64,
    pub tls: u64,
    pub lower: u64,
    pub top: u64,
    pub hz: u64,
    pub gateway: u64,
    root: u64,
    authorization: u64,
}

fn current<T>(f: impl FnOnce(&mut Worker) -> T) -> T {
    machine::disable_preemption();
    let result = {
        let mut state = THREAD.lock();
        let w = state.as_mut().unwrap();
        let now = machine::ticks();
        require(
            ACTIVE.load(Ordering::Acquire)
                && matches!(w.mode, Mode::Chain | Mode::Rival)
                && !w.host.off_stack
                && w.host.roots.0 == machine::root()
                && w.host.r.tls == tls()
                && now < w.host.deadline
                && now
                    .checked_sub(w.start)
                    .and_then(|v| w.used.checked_add(v))
                    .is_some_and(|n| n < w.allowance),
        );
        f(w)
    };
    machine::enable_preemption();
    result
}

impl Root {
    pub(super) fn capture() -> Self {
        current(|w| {
            let r = &w.host.r;
            require(w.effective == r.id.principal && word(tls(), 8) == r.id.principal);
            Self::snapshot(w)
        })
    }
    pub(super) fn snapshot(w: &Worker) -> Self {
        let r = &w.host.r;
        Self {
            thread: w.thread.instance(),
            principal: r.id.principal,
            tls: r.tls,
            lower: r.stack,
            top: r.stack + STACK_BYTES,
            hz: r.boot.clock_hz(),
            gateway: r.id.invoke_va,
            root: w.host.roots.0,
            authorization: w.host.authorized_at,
        }
    }
    fn verify(&self, w: &Worker, principal: u64) {
        let mut current = self.thread;
        if let Some(charged) = w.stop.charge {
            require(self.authorization < w.host.authorized_at);
            match (w.mode, w.stop.expired) {
                (Mode::Chain, Some(prior)) => {
                    require(prior >= w.allowance && charged < w.allowance);
                    current.seq = current.seq.checked_add(4).unwrap();
                }
                (Mode::Chain, None) => require(charged >= w.allowance),
                (Mode::Rival, None) => require(charged < w.allowance),
                _ => fail("chain authorization history"),
            }
            current.seq = current.seq.checked_add(4).unwrap();
        } else {
            require(self.authorization == w.host.authorized_at);
        }
        require(
            current == w.thread.instance()
                && self.root == w.host.roots.0
                && self.tls == tls()
                && self.principal == w.host.r.id.principal
                && w.effective == principal
                && word(self.tls, 8) == self.principal,
        );
    }
    pub(crate) fn check(&self, principal: u64) {
        current(|w| self.verify(w, principal))
    }
    pub(crate) fn switch(&self, from: u64, to: u64) {
        current(|w| {
            self.verify(w, from);
            w.effective = to;
        })
    }
    pub(crate) fn space<T>(&self, f: impl FnOnce(&mut Space<4>) -> T) -> T {
        current(|w| {
            self.verify(w, self.principal);
            f(w.host.local.as_mut().unwrap())
        })
    }
}

pub(crate) fn run(
    boot: &'static BootInfo<'static>,
    pool: Memory,
    low: u64,
    ram: (u64, u64, u64),
) -> Result<(), &'static str> {
    let half = pool.bytes / 2;
    let first = Memory {
        bytes: half,
        ..pool
    };
    let second = Memory {
        bytes: half,
        pa: pool.pa + half,
        va: pool.va + half,
        ..pool
    };
    install(boot, first, low, ram, Mode::Chain, 0, None).map_err(|_| "chain registration")?;
    let stamp = launch(None)
        .map_err(|_| "chain activation")?
        .ok_or("missing chain expiry")?;
    install(boot, second, low, ram, Mode::Rival, 1, None).map_err(|_| "rival registration")?;
    require(launch(None).map_err(|_| "rival activation")? == Some(1));
    require(handoff::resume_chain(stamp).map_err(|_| "chain continuation")? == Some(2));
    handoff::resume_sender().map_err(|_| "rival retry")?;
    handoff::resume(2).map_err(|_| "chain return")?;
    log(format_args!("GLENDA:CHAIN_DRAIN thread=2 bindings=0"));
    Ok(())
}

/// Both handoffs occur after returning from LLGo, with no live inline frame.
pub(crate) fn yield_route(rival: bool) {
    current(|w| {
        require(
            w.mode == if rival { Mode::Rival } else { Mode::Chain }
                && w.effective == w.host.r.id.principal,
        )
    });
    require(if rival {
        handoff::pause(1) == 0
    } else {
        handoff::pause(2) == 2
    });
}

/// Only the published lock-free checkpoint can suspend a budget IRQ.
/// Remain masked until the original vector restores the interrupted PC.
pub(super) fn expired() {
    let (root, effective) = crate::leaf::chain::witness();
    let deadline = {
        let mut state = THREAD.try_lock().unwrap();
        let w = state.as_mut().unwrap();
        root.verify(w, effective);
        require(
            w.observed
                && w.mode == Mode::Chain
                && w.stop.charge.is_none()
                && w.stop.message.replace(root.authorization).is_none(),
        );
        w.host.deadline
    };
    #[cfg(target_arch = "riscv64")]
    let vector = {
        let status: u64;
        let vec: u64;
        // SAFETY: The current S-mode IRQ must have interrupted supervisor
        // execution with SIE set. The vector itself already saves sepc.
        unsafe {
            asm!("csrr {}, sstatus","csrr {}, stvec",out(reg)status,out(reg)vec,options(nostack))
        };
        require(status & 0x122 == 0x120);
        vec
    };
    handoff::park();
    {
        let mut state = THREAD.try_lock().unwrap();
        let w = state.as_mut().unwrap();
        root.verify(w, effective);
        let now = machine::ticks();
        require(
            ACTIVE.load(Ordering::Acquire)
                && w.mode == Mode::Chain
                && w.host.roots.0 == machine::root()
                && !w.host.off_stack
                && w.stop.saved == 0
                && w.stop.message.is_none()
                && w.stop.reply.take() == Some(root.authorization)
                && now < deadline
                && now < w.host.deadline
                && w.used == 0
                && now.checked_sub(w.start).is_some_and(|n| n < w.allowance),
        );
        // A fresh CPU permit cannot move the chain's original wall limit.
        // Preserve the new slice's start when shortening its timer.
        w.host.deadline = w.host.deadline.min(deadline);
        w.rearm(w.start);
    }
    crate::leaf::chain::resume();
    #[cfg(target_arch = "riscv64")]
    // SAFETY: A timer on the boot stack may have cleared SPP. Restore
    // the original budget vector and validated bits with SIE still masked.
    unsafe {
        asm!("csrw stvec, {}", "csrs sstatus, {}", in(reg)vector,in(reg)0x120_u64,options(nostack))
    };
    #[cfg(target_arch = "x86_64")]
    machine::resume_budget_irq();
}

/// A diagnostic management action at D's entry, never callable over Invoke.
/// No Rust borrow, lock or reply to an earlier frame crosses the stack exit.
pub(crate) fn revoke(root: Root, effective: u64) -> ! {
    machine::disable_preemption();
    {
        let mut state = THREAD.try_lock().unwrap();
        let w = state.as_mut().unwrap();
        root.verify(w, effective);
        let now = machine::ticks();
        w.charge(now);
        require(
            ACTIVE.load(Ordering::Acquire)
                && w.mode == Mode::Chain
                && w.host.roots.0 == machine::root()
                && !w.host.off_stack
                && w.used < w.allowance
                && now < w.host.deadline
                && w.stop.charge.is_some()
                && w.old.is_none(),
        );
        let old = w.thread.instance();
        w.revoke();
        w.fence_check();
        require(
            w.old == Some(old)
                && w.thread.instance().generation == old.generation + 1
                && w.host.r.ticket.is_some(),
        );
    }
    leave()
}
