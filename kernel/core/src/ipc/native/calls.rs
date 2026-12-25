//! The native scheduler owns both stopped subjects' continuations. A parked
//! Invoke has no return registers until poll or a delivery supplies them.
use super::*;
use crate::{
    cspace::{BUSY, STALE},
    invoke::{USER_ADDRESS, USER_SPACE},
    ipc::{AcceptCall, CallTarget, Caller},
};

pub const CALL_FEATURE: u64 = 1 << 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Dispatch {
    Return(Reply),
    /// Save the current frame and run a different subject.
    Park,
    /// Save the caller and resume the receiver's parked 0615 with this reply.
    Deliver(Reply),
}

/// Snapshot from the scheduler under the same lock as both windows. A
/// receiver without an eligible local execution permit has until=0.
#[derive(Clone, Copy)]
pub struct Execution {
    pub ticks: u64,
    pub cpu: u32,
    pub receiver_until_ns: u64,
}

#[derive(Clone, Copy)]
enum Waiting {
    Call,
    Collect { epoch: u64, id: u64, deadline: u64 },
}

pub(super) struct State {
    pub(super) generation: u64,
    caller: Caller,
    accept: Option<(AcceptCall, u64)>,
    waiting: Option<Waiting>,
    retired: [bool; 2],
}

impl State {
    pub(super) fn bind(
        channel: &mut Channel<'_, CAPACITY, 16>,
        receiver: &mut Space<16>,
    ) -> Result<Self, i64> {
        // This pair has immutable execution contexts. Only the constructor
        // holds the management grants, never either unprivileged subject.
        let space_oid = receiver.lookup(USER_SPACE)?.oid;
        let mut owner = Space::<2>::new(channel.sender.partition());
        let bind = 1 << 15;
        owner.install(1, ENDPOINT, 6, bind | 16, false)?;
        owner.install(2, space_oid, 4, bind, false)?;
        let generation = channel.bind_receiver(&owner, 1, 2, space_oid, receiver)?.1;
        Ok(Self {
            generation,
            caller: Caller {
                thread_oid: channel.sender.lookup(USER_SELF)?.oid,
                address_oid: channel.sender.lookup(USER_ADDRESS)?.oid,
                exec_gen: 1,
            },
            accept: None,
            waiting: None,
            retired: [false; 2],
        })
    }
}

impl Pair<'_> {
    pub(super) fn runnable(&self, role: UserRole) -> Result<(), i64> {
        if self.calls.retired[role as usize] {
            return Err(STALE);
        }
        if self.parked(role).is_some() {
            return Err(BUSY);
        }
        Ok(())
    }

    pub fn scheduled<W: Window>(
        &mut self,
        boot: &BootInfo<'_>,
        role: UserRole,
        req: Request,
        run: Execution,
        sender: &mut W,
        receiver: &mut W,
    ) -> Dispatch {
        let op = req.method as u32;
        if req.number != INVOKE || !matches!(op, 0x60f | 0x615 | 0x517 | 0x518) {
            let window = match role {
                UserRole::Sender => sender,
                UserRole::Receiver => receiver,
            };
            return Dispatch::Return(self.invoke(boot, role, req, run.ticks, window));
        }
        if let Err(code) = self.runnable(role) {
            return Dispatch::Return(Reply::error(code));
        }
        self.direct(boot, role, req, run, receiver)
            .unwrap_or_else(|code| Dispatch::Return(Reply::error(code)))
    }

    fn direct(
        &mut self,
        boot: &BootInfo<'_>,
        role: UserRole,
        req: Request,
        run: Execution,
        receiver: &mut impl Window,
    ) -> Result<Dispatch, i64> {
        let op = req.method as u32;
        let h = req.handle;
        let v = self.space(role).lookup(h)?;
        if u32::from(v.ty) != op >> 8 {
            return Err(WRONG_TYPE);
        }
        let authorized = match op {
            0x60f => role == UserRole::Sender && v.rights & SEND != 0,
            0x615 => role == UserRole::Receiver && v.rights & RECV != 0,
            _ => h == USER_SELF,
        };
        if !authorized {
            return Err(DENIED);
        }
        if req.method >> 32 != 0 {
            return Err(INVALID);
        }
        if boot.features() & CALL_FEATURE == 0 {
            return Err(UNSUPPORTED);
        }
        let now = boot.now_ns(run.ticks);
        let [a, b, c, d] = req.args;
        let ep = Receiver {
            space: &self.receiver,
            h: RECEIVE_HANDLE,
            principal: UserRole::Receiver.principal(),
            instance: self.calls.generation,
        };
        let ch = &mut self.channel;
        let caller = self.calls.caller;
        match op {
            0x615 if b | c | d == 0 => {
                if h != RECEIVE_HANDLE {
                    return Err(DENIED);
                }
                let token = ch.accept_call(ep, a, now)?;
                self.calls.accept = Some((token, a));
                Ok(Dispatch::Park)
            }
            0x60f => {
                // Even with no eligible target, call() checks authority, range
                // and the occupied single slot before reporting a miss.
                let mut target = self.calls.accept.map(|(token, _)| CallTarget {
                    token,
                    receiver: ep,
                    cpu: run.cpu,
                    until: run.receiver_until_ns,
                    output: receiver.output(),
                });
                let delivery = ch.call(h, req.args, caller, now, target.as_mut_slice())?;
                self.calls.accept = None;
                self.calls.waiting = Some(Waiting::Call);
                Ok(Dispatch::Deliver(delivery.registers))
            }
            0x517 | 0x518 if d != 0 || op == 0x518 && c != 0 => Err(INVALID),
            0x517 | 0x518 if role != UserRole::Sender => Err(STALE),
            0x518 => {
                ch.cancel_call(caller, a, b)?;
                Ok(Dispatch::Return(Reply(0, 0, 0)))
            }
            0x517 => match ch.collect_call(caller, a, b, c, now)? {
                Some(r) => Ok(Dispatch::Return(r)),
                None => {
                    self.calls.waiting = Some(Waiting::Collect {
                        epoch: a,
                        id: b,
                        deadline: c,
                    });
                    Ok(Dispatch::Park)
                }
            },
            _ => Err(INVALID),
        }
    }

    pub fn parked(&self, role: UserRole) -> Option<u64> {
        match role {
            UserRole::Receiver => self.calls.accept.map(|(_, end)| end),
            UserRole::Sender => self.calls.waiting.map(|w| match w {
                Waiting::Call => u64::MAX,
                Waiting::Collect { deadline, .. } => deadline,
            }),
        }
    }

    /// Retry on a service reply, an ordinary arrival or a clock interrupt.
    /// An unrelated wake can only cause PENDING on the original 060F.
    pub fn poll(&mut self, role: UserRole, now: u64, interrupt: bool) -> Option<Reply> {
        let caller = self.calls.caller;
        let ch = &mut self.channel;
        match role {
            UserRole::Receiver => {
                let (token, _) = self.calls.accept?;
                let status = ch
                    .poll_accept_call(token, now, interrupt)
                    .expect("registered receiver")?;
                self.calls.accept = None;
                Some(Reply::error(status))
            }
            UserRole::Sender => {
                let result = match self.calls.waiting? {
                    Waiting::Call if !interrupt && ch.direct_active() => return None,
                    Waiting::Call => ch.resume_call(caller),
                    Waiting::Collect {
                        epoch,
                        id,
                        deadline,
                    } => match ch.collect_call(caller, epoch, id, deadline, now) {
                        Ok(None) => return None,
                        Ok(Some(r)) => Ok(r),
                        Err(e) => Err(e),
                    },
                };
                self.calls.waiting = None;
                Some(result.unwrap_or_else(Reply::error))
            }
        }
    }

    pub fn retire(&mut self, role: UserRole) -> Result<(), i64> {
        if self.calls.retired[role as usize] {
            return Err(STALE);
        }
        match role {
            UserRole::Receiver => {
                self.channel.retire_receiver(Receiver {
                    space: &self.receiver,
                    h: RECEIVE_HANDLE,
                    principal: role.principal(),
                    instance: self.calls.generation,
                })?;
                self.calls.accept = None;
            }
            UserRole::Sender => {
                if self.channel.direct.is_some() {
                    self.channel.abandon_call(self.calls.caller)?;
                }
                self.calls.waiting = None;
            }
        }
        self.calls.retired[role as usize] = true;
        Ok(())
    }
}
