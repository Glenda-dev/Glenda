//! The boot chain uses one real 040A carrier. Each nested hop retains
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
                && w.mode == Mode::Chain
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
        require(
            self.thread == w.thread.instance()
                && self.root == w.host.roots.0
                && self.tls == tls()
                && self.authorization == w.host.authorized_at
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
    install(boot, pool, low, ram, Mode::Chain, 0, None).map_err(|_| "chain registration")?;
    require(launch(None).map_err(|_| "chain activation")?.is_none());
    log(format_args!("GLENDA:CHAIN_DRAIN thread=1 bindings=0"));
    Ok(())
}
