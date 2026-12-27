//! Cold control of registered schedulers. Registration transfers the real,
//! detached CPU, never a copy reconstructed from a boot directory entry.
//! Only the endpoint is shared. The worker runs on the target processor.
//! No service, IPI, timer or translation operation under either guard.
use super::*;
use core::sync::atomic::AtomicU64;
use glenda_core::{
    cspace::{AGAIN, BUSY, STALE},
    invoke::NOTIFY,
    ipc::Notification,
    scheduling::{Context, Cpu, CpuBarrier, Input, Online},
};
use spin::{Mutex, Once};

type Result<T> = core::result::Result<T, i64>;
trait Endpoint: Sync {
    fn request(&self, space: &mut Space<256>, r: Request) -> Reply;
    fn epoch(&self) -> u64;
}
static ENDPOINTS: [Once<&'static dyn Endpoint>; MAX_CPUS] = [const { Once::new() }; MAX_CPUS];
static CENSUS: Once<&'static Online> = Once::new();

pub(super) fn invoke(i: usize, space: &mut Space<256>, r: Request) -> Option<Reply> {
    Some(ENDPOINTS.get(i)?.get()?.request(space, r))
}
pub(super) fn epoch(i: usize) -> Option<u64> {
    Some(ENDPOINTS.get(i)?.get()?.epoch())
}

// This is the first CSpace adapter. Transfer to any other principal requires
// its own authenticated context and ticket sink, never a caller-supplied ID.
fn context<'s>(
    space: &'s mut Space<256>,
    n: &'s mut Notification<1>,
    h: u64,
) -> Context<'s, 256, 1> {
    Context {
        space,
        subject: 1,
        notification: n,
        target: h,
        allowed: 0,
        boot_root: true,
        admin: false,
    }
}

#[derive(Clone, Copy)]
struct Work {
    target: u64,
    epoch: u64,
    online: bool,
}
struct State<const N: usize, const T: usize, const B: usize> {
    cpu: Cpu<'static, N, T, B>,
    pending: Option<Work>,
    closed: bool,
}
pub(in crate::smp) struct Controller<const N: usize, const T: usize, const B: usize> {
    state: Mutex<State<N, T, B>>,
    census: &'static Online,
    id: u32,
    epoch: AtomicU64,
    urgent: AtomicBool,
}
impl<const N: usize, const T: usize, const B: usize> Endpoint for Controller<N, T, B> {
    fn epoch(&self) -> u64 {
        self.epoch.load(Acquire)
    }
    fn request(&self, s: &mut Space<256>, r: Request) -> Reply {
        let mut state = self.state.lock();
        if r.method == 0x416 && state.closed {
            return Reply::error(UNSUPPORTED);
        }
        let mut n = Notification::new(NOTIFY);
        let c = &mut context(s, &mut n, r.handle);
        let reply = state.cpu.invoke(c, r, Input::Census(self.census), 0);
        if r.method == 0x416 && reply.0 == -16 {
            state.pending = Some(Work {
                target: r.handle,
                epoch: r.args[0],
                online: r.args[1] == 1,
            });
            self.urgent.store(true, Release);
        }
        reply
    }
}
/// A unique worker is retained by the processor which surrendered the CPU.
pub(in crate::smp) struct Worker<const N: usize, const T: usize, const B: usize>(
    &'static Controller<N, T, B>,
);

// The first integration explicitly transfers ownership after its GSC1
// run. No resident, VM or native product implicitly registers a CPU.
#[allow(dead_code)]
impl<const N: usize, const T: usize, const B: usize> Controller<N, T, B> {
    pub(in crate::smp) fn new(cpu: Cpu<'static, N, T, B>, census: &'static Online) -> Result<Self> {
        let (id, epoch, _) = cpu.detached()?;
        Ok(Self {
            state: Mutex::new(State {
                cpu,
                pending: None,
                closed: false,
            }),
            census,
            id,
            epoch: AtomicU64::new(epoch),
            urgent: AtomicBool::new(false),
        })
    }
    pub(in crate::smp) fn register(&'static self, index: usize) -> Result<Worker<N, T, B>> {
        if index != self.id as usize || index >= MAX_CPUS {
            return Err(DENIED);
        }
        if !core::ptr::eq(*CENSUS.call_once(|| self.census), self.census) {
            return Err(DENIED);
        }
        let mut installed = false;
        ENDPOINTS[index].call_once(|| {
            installed = true;
            self
        });
        if !installed {
            return Err(BUSY);
        }
        Ok(Worker(self))
    }
}

struct Proof(u32, u64, bool, Result<()>);
impl CpuBarrier for Proof {
    fn change(&mut self, id: u32, e: u64, on: bool) -> Result<()> {
        if (self.0, self.1, self.2) != (id, e, on) {
            return Err(STALE);
        }
        self.3
    }
}
#[allow(dead_code)]
impl<const N: usize, const T: usize, const B: usize> Worker<N, T, B> {
    /// Run the platform barrier without CSpace or endpoint locks. AGAIN
    /// leaves the same ticket, generation and urgent command outstanding.
    pub(in crate::smp) fn progress(
        &mut self,
        boot: &BootInfo<'_>,
        hal: &mut impl CpuBarrier,
    ) -> Result<bool> {
        let ctl = self.0;
        if !ctl.urgent.load(Acquire) {
            return Ok(false);
        }
        let job = ctl.state.lock().pending.ok_or(STALE)?;
        let result = hal.change(ctl.id, job.epoch, job.online);
        if result == Err(AGAIN) {
            return Ok(false);
        }
        let mut proof = Proof(ctl.id, job.epoch, job.online, result);
        let mut s = crate::platform::INITIAL.lock();
        let mut state = ctl.state.lock();
        let mut n = Notification::new(NOTIFY);
        let c = &mut context(&mut s, &mut n, job.target);
        let result = state
            .cpu
            .complete_control(c, boot.now_ns(machine::ticks()), &mut proof);
        match result {
            Ok(()) => ctl.epoch.store(job.epoch + 1, Release),
            Err(-21) => state.closed = true,
            // The hardware proof may never be run twice. A stale local
            // clock or a lost ticket sink cannot safely reopen admission.
            Err(e) => {
                state.closed = true;
                return Err(e);
            }
        }
        state.pending = None;
        ctl.urgent.store(false, Release);
        result.map(|()| true)
    }
}

// Retain the last verified 0417 record but close further control admission.
// Losing the owner after acceptance quarantines instead of recycling the CPU.
impl<const N: usize, const T: usize, const B: usize> Drop for Worker<N, T, B> {
    fn drop(&mut self) {
        let ctl = self.0;
        let job = {
            let mut state = ctl.state.lock();
            state.closed = true;
            state.pending.take()
        };
        if let Some(job) = job {
            let mut s = crate::platform::INITIAL.lock();
            let mut n = Notification::new(NOTIFY);
            let c = &mut context(&mut s, &mut n, job.target);
            let mut abort = Proof(ctl.id, job.epoch, job.online, Err(-21));
            // On failure complete_control never advances the clock. MAX
            // ensures the error is accepted even after a timer failure.
            let _ = ctl
                .state
                .lock()
                .cpu
                .complete_control(c, u64::MAX, &mut abort);
            ctl.urgent.store(false, Release);
        }
    }
}
