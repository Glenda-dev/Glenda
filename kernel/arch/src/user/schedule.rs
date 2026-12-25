//! Single-CPU diagnostic policy. A stopped task retains its own remaining
//! ticks. A timer can interrupt the receiver without touching its registers.
use super::*;

pub(super) struct Schedule {
    sender: Mapping,
    receiver: Mapping,
    pub(super) pair: Pair<'static>,
    peer: Option<Saved>,
    active: UserRole,
    retired: bool,
    issued: u64,
    left: [u64; 2],
    armed: Option<u64>,
    other_wake: Option<u64>,
    deliveries: u16,
    #[cfg(feature = "native-bench")]
    previous: u64,
    cpu: u32,
}

fn write(regs: &mut [u64; 32], Reply(status, v0, v1): Reply) {
    let [s, a, b, ..] = machine::OUTPUTS;
    regs[s] = status as u64;
    regs[a] = v0;
    regs[b] = v1;
}

fn other(role: UserRole) -> UserRole {
    match role {
        UserRole::Sender => UserRole::Receiver,
        UserRole::Receiver => UserRole::Sender,
    }
}

impl Schedule {
    pub(super) fn new(sender: Mapping, receiver: Mapping, pair: Pair<'static>) -> Self {
        Self {
            sender,
            receiver,
            pair,
            peer: None,
            active: UserRole::Sender,
            retired: false,
            issued: 0,
            left: [0; 2],
            armed: None,
            other_wake: None,
            deliveries: 0,
            #[cfg(feature = "native-bench")]
            previous: 0,
            cpu: 0,
        }
    }

    pub(super) fn current(&self) -> UserRole {
        self.active
    }

    pub(super) fn start(&mut self, boot: &BootInfo<'_>) -> u64 {
        self.cpu = boot.cpus().find(|c| c.flags == 3).expect("boot CPU").index;
        // Two separate, nonrenewable one-second diagnostic permits.
        self.left = [boot.clock_hz(); 2];
        self.issued = machine::ticks();
        self.arm(boot, None);
        self.sender.root
    }

    fn expires(&self) -> u64 {
        self.issued
            .checked_add(self.left[self.active as usize])
            .unwrap_or_else(|| fail("user permit overflow"))
    }

    pub(super) fn acknowledge(&mut self) -> u64 {
        machine::acknowledge_timer().unwrap_or_else(|e| fail(e));
        self.armed = None;
        let now = machine::ticks();
        if now >= self.expires() {
            fail("user permit exhausted");
        }
        now
    }

    fn program(&mut self, deadline: u64) {
        // A pending earlier tick can service the new owner. The IRQ path
        // checks absolute deadlines before waking either continuation and
        // re-arms even on an early interrupt. Never delay an earlier alarm.
        if self.armed.is_some_and(|old| old <= deadline) {
            return;
        }
        machine::arm_timer(deadline).unwrap_or_else(|e| fail(e));
        self.armed = Some(deadline);
    }

    pub(super) fn arm(&mut self, boot: &BootInfo<'_>, query: Option<u64>) {
        let mut deadline = self.expires();
        if let Some(end) = self.pair.parked(other(self.active))
            && end != u64::MAX
        {
            deadline = deadline.min(boot.clock_scale().ticks_ceil(end));
        }
        if let Some(when) = self.other_wake {
            deadline = deadline.min(when);
        }
        if let Some(when) = query {
            deadline = deadline.min(when);
        }
        self.program(deadline);
    }

    fn switch(
        &mut self,
        boot: &BootInfo<'_>,
        regs: &mut [u64; 32],
        pc: u64,
        reply: Option<Reply>,
    ) -> u64 {
        let target = other(self.active);
        if self.pair.parked(target).is_some() || self.left[target as usize] == 0 {
            fail("invalid user activation");
        }
        let root = match target {
            UserRole::Sender => self.sender.root,
            UserRole::Receiver => self.receiver.root,
        };
        let now = machine::ticks();
        if now >= self.expires() {
            fail("expired user permit");
        }
        self.left[self.active as usize] = self.expires() - now;
        self.issued = now;
        self.active = target;
        let next = self
            .peer
            .as_mut()
            .unwrap_or_else(|| fail("no saved user frame"));
        if let Some(result) = reply {
            write(&mut next.registers, result);
        }
        let next_pc = next.pc;
        machine::replace_user(root, &mut next.extra);
        if self.retired {
            *regs = next.registers;
            self.peer = None;
        } else {
            // Both integer frames are already in pinned storage. Exchange
            // them in place instead of copying the entire continuation out.
            core::mem::swap(regs, &mut next.registers);
            next.pc = pc;
        }
        fence(Ordering::Release);
        self.arm(boot, None);
        next_pc
    }

    fn enter_receiver(&mut self, boot: &BootInfo<'_>, regs: &mut [u64; 32], pc: u64) -> u64 {
        let offset = (glenda_receiver_fixture as *const () as u64)
            .checked_sub(glenda_user_fixture as *const () as u64)
            .filter(|v| *v < CODE_BYTES)
            .unwrap_or_else(|| fail("receiver code range"));
        let mut registers = [0; 32];
        registers[machine::INPUTS[0]] = RECEIVE_HANDLE;
        registers[machine::START_RX] = RX;
        registers[machine::USER_SP] = STACK + PAGE;
        self.peer = Some(Saved {
            registers,
            pc: CODE + offset,
            extra: machine::UserState::initial(),
        });
        self.switch(boot, regs, pc, None)
    }

    pub(super) fn interrupt(
        &mut self,
        test: &Test,
        regs: &mut [u64; 32],
        pc: u64,
        now: u64,
    ) -> u64 {
        let peer = other(self.active);
        let external = self.other_wake.is_some_and(|t| now >= t);
        if external {
            self.other_wake = None;
            let wake = u64::from(self.deliveries / 2);
            if peer != UserRole::Sender
                || !matches!(self.deliveries, 2 | 4)
                || test
                    .receiver_timer
                    .compare_exchange(wake - 1, wake, Ordering::Release, Ordering::Relaxed)
                    .is_err()
            {
                fail("unexpected direct IPC timer");
            }
        }
        if let Some(wake) = self.pair.poll(peer, test.boot.now_ns(now), external) {
            return self.switch(&test.boot, regs, pc, Some(wake));
        }
        // A timer may have been reprogrammed after the IRQ became pending.
        self.arm(&test.boot, None);
        pc
    }

    pub(super) fn invoke(
        &mut self,
        test: &Test,
        regs: &mut [u64; 32],
        next: u64,
        req: Request,
    ) -> (u64, bool) {
        let boot = &test.boot;
        let ticks = machine::ticks();
        if ticks >= self.expires() {
            fail("expired user invocation");
        }
        let run = Execution {
            ticks,
            cpu: self.cpu,
            receiver_until_ns: if self.retired {
                0
            } else {
                boot.now_ns(ticks.saturating_add(self.left[UserRole::Receiver as usize]))
            },
        };
        let before = self.pair.cursors();
        fence(Ordering::Acquire);
        let result = self.pair.scheduled(
            boot,
            self.active,
            req,
            run,
            &mut self.sender,
            &mut self.receiver,
        );
        // Direct replies go to the saved registers. The read-only RX
        // cursor lines need publishing only if this operation moved one.
        if self.pair.cursors() != before {
            self.sender.publish(&self.pair, before.2);
        }
        match result {
            Dispatch::Return(r) => {
                write(regs, r);
                if self.active == UserRole::Sender && !self.retired {
                    if self.peer.is_none() && self.pair.cursors().0 != 0 {
                        return (self.enter_receiver(boot, regs, next), false);
                    }
                    // An ordinary request wakes AcceptCall even if another
                    // operation would cancel that request before a Take.
                    if let Some(wake) =
                        self.pair
                            .poll(UserRole::Receiver, boot.now_ns(ticks), false)
                    {
                        return (self.switch(boot, regs, next, Some(wake)), false);
                    }
                }
                (next, r.0 == 0)
            }
            Dispatch::Park => {
                let wake = self
                    .pair
                    .poll(other(self.active), boot.now_ns(ticks), false);
                (self.switch(boot, regs, next, wake), false)
            }
            Dispatch::Deliver(_) | Dispatch::Short(_) => {
                #[cfg(feature = "native-bench")]
                if let Some(index) = self.deliveries.checked_sub(4) {
                    bench::observe(&mut self.previous, index as usize, ticks, req);
                }
                let wake = match result {
                    Dispatch::Deliver(reply) => Some(reply),
                    Dispatch::Short(values) => {
                        let peer = self
                            .peer
                            .as_mut()
                            .unwrap_or_else(|| fail("no Short receiver"));
                        for (index, value) in machine::OUTPUTS.into_iter().zip(values) {
                            peer.registers[index] = value;
                        }
                        None
                    }
                    _ => unreachable!(),
                };
                self.deliveries = self
                    .deliveries
                    .checked_add(1)
                    .unwrap_or_else(|| fail("user delivery overflow"));
                if matches!(self.deliveries, 2 | 4) {
                    // Give each second blocked caller an independent, physical
                    // timer wake while the receiver is executing at CPL3/EL0/U.
                    self.other_wake = Some(ticks + boot.clock_hz().div_ceil(1000));
                }
                (self.switch(boot, regs, next, wake), false)
            }
        }
    }

    pub(super) fn exit(&mut self, test: &Test, regs: &mut [u64; 32]) -> u64 {
        let calls = test.boot.features() & CALL_FEATURE != 0;
        self.pair
            .retire(self.active)
            .unwrap_or_else(|_| fail("user retirement"));
        if self.active == UserRole::Receiver {
            if calls {
                if usize::from(self.deliveries) != 4 + 4 * ROUNDS
                    || test.receiver_timer.load(Ordering::Acquire) != 2
                    || self.pair.cursors() != (2, 1, 1, 4)
                {
                    fail("user Call settlement");
                }
                log(format_args!(
                    "GLENDA:USER_CALL immediate=66 pending=66 timer=1 ordinary=AGAIN"
                ));
                log(format_args!(
                    "GLENDA:USER_SHORT tag=9 immediate=30 pending=30 cookie=41 timer=1"
                ));
            } else if self.pair.cursors() != (1, 0, 1, 2) {
                fail("receiver completion");
            }
            self.retired = true;
            log(format_args!("GLENDA:USER_REPLY"));
            return self.switch(&test.boot, regs, 0, None);
        }
        if !self.retired || self.pair.cursors() != (2, 2, 2, 3 + 2 * u64::from(calls)) {
            fail("user CQ accounting");
        }
        machine::stop_timer().unwrap_or_else(|e| fail(e));
        #[cfg(feature = "native-bench")]
        bench::report(test.boot.clock_hz(), self.deliveries);
        log(format_args!("GLENDA:USER_CANCEL"));
        log(format_args!("GLENDA:USER"));
        log(format_args!("GLENDA:PASS"));
        machine::shutdown()
    }
}
