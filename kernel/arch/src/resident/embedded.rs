//! One approved Linux execution, multiplexed by the local cluster
//! provider. The second supervisor root has no storage or NIC MMIO grants.
//! Submit/return is synchronous. Only a value packet survives a root switch.
use super::*;
use crate::startup::{Ram, fabric};
use glenda_module::{
    assembly::fabric::{FilePermit, WORKER_TEXT},
    product::{Personality, Root},
};
use remote::{Packet, Remote};
type Check<T> = Result<T, &'static str>;
mod relay;
mod wait;

// Keep the syscall numbers and restart width in sync with Linux Persona.
// arm64, rv64 and loong64 use asm-generic. Even with RVC, ECALL is 4 bytes.
const AMD64: bool = machine::MACHINE == 62;
const SYS_WRITE: u64 = if AMD64 { 1 } else { 64 };
const SYS_PREAD: u64 = if AMD64 { 17 } else { 67 };
const SYS_FUTEX: u64 = if AMD64 { 202 } else { 98 };
const TRAP_BYTES: u64 = if AMD64 { 2 } else { 4 };

struct State {
    relay: Option<relay::Relay>,
    reverse: bool,
    returned: bool,
    aio_wait: bool,
    park: bool,
    words: Option<wait::Words>,
    notified: bool,
    sealed: Option<(usize, [u64; 8])>,
    root: u64,
    low: u64,
    native: u64,
    empty: u64,
    alias: [u64; 128],
    started: bool,
    done: bool,
    closed: bool,
    op: u64,
    reply: Option<Packet>,
    staged: bool,
    message: Packet,
    result: Check<u64>,
}
static STEP: Mutex<Option<State>> = Mutex::new(None);

fn part<'a>(p: &mut &'a [u8]) -> Check<&'a [u8]> {
    let (len, tail) = p.split_first_chunk::<4>().ok_or("short resident package")?;
    let (value, rest) = tail
        .split_at_checked(u32::from_le_bytes(*len) as usize)
        .ok_or("short resident module")?;
    *p = rest;
    Ok(value)
}

pub(crate) fn reserve(
    boot: &BootInfo<'_>,
    src: Root<'_>,
    ram: &mut Ram,
    native: &mut Tables,
) -> Check<()> {
    if src.get(b"etc/glenda/services") != Ok(b"cluster-v1\n") || HOST.get().is_some() {
        return Err("Linux controller authority");
    }
    let file = FilePermit::read(src)?;
    let code = src.get(WORKER_TEXT)?;
    let relay = code
        .strip_prefix(b"GKP1")
        .map(|data| relay::Relay::new(data, &file))
        .transpose()?;
    // Signed GKA1/GKB1 bind A's temporary CPU to B's Linux task.
    // A initializes the shared object before replying to Bind.
    let worker = match file.node {
        1 => code.strip_prefix(b"GKA1"),
        2 => code.strip_prefix(b"GKB1"),
        _ => None,
    };
    // The reverse web executor owns the initial window clearing right.
    // Its peer holds the Linux scheduler, the volume and the relay.
    let direct = file.node == 2 && code.starts_with(b"GDB1");
    let words =
        direct || file.node == 1 && code == b"GTA1" || file.node == 2 && code.starts_with(b"GTB1");
    let park =
        words || file.node == 1 && code == b"GWA1" || file.node == 2 && code.starts_with(b"GWB1");
    let aio = match file.node {
        1 | 2 if park => Some(&code[4..]),
        1 if code == b"GHA1" => Some(&code[4..]),
        2 => code.strip_prefix(b"GHB1"),
        _ => None,
    };
    let reverse = worker.is_some() || aio.is_some();
    let relay = match worker {
        Some(data) if file.node == 2 => Some(relay::Relay::new(
            data.get(..4).ok_or("keeper block")?,
            &file,
        )?),
        _ => relay,
    };
    let relay = match aio {
        Some(data) if words && file.node == 2 => {
            Some(relay::Relay::with_cold(data, &file, direct)?)
        }
        Some(data) if file.node == 2 => Some(relay::Relay::new(data, &file)?),
        _ => relay,
    };
    let r = if aio.is_some() {
        Remote::controller(&[0; 4096], &file, true)?
    } else if let Some(data) = worker {
        Remote::controller(if file.node == 2 { &data[4..] } else { data }, &file, false)?
    } else if relay.is_some() {
        Remote::controller(&[0; 4096], &file, false)?
    } else if code == b"GWN1" {
        Remote::controller(&[0; 4096], &file, true)?
    } else {
        Remote::new(code.strip_prefix(b"GRX1").ok_or("worker image")?, &file)?
    };
    let mut p = src
        .get(b"lib/glenda/linux.pkg")?
        .strip_prefix(b"GLP1")
        .ok_or("resident package")?;
    let index = Approval::verify(
        part(&mut p)?,
        N - 1,
        option_env!("GLENDA_MODULE_PUBLIC").ok_or("module authority")?,
    )?;
    let product = index.product().ok_or("resident product")?;
    product.check_machine(boot.machine())?;
    if product.personality != Personality::System {
        return Err("Linux module authority");
    }
    let bytes = 544 * M;
    let base = ram.reserve(bytes, 2 * M)?;
    let region = boot
        .memory()
        .find(|m| m.kind == FREE && m.attr == 0 && base >= m.pa && base + bytes <= m.pa + m.bytes)
        .ok_or("Linux arena grant")?;
    let layout = Layout::new(base, bytes, SMALL)?;
    // SAFETY: the private grant is reserved and never in Native's page pool.
    unsafe { ptr::write_bytes((machine::DIRECT + base) as *mut u8, 0, bytes as usize) };
    if file.node == 1 && !reverse || relay.is_some() {
        let volume = src.get(b"lib/glenda/boot.pages")?;
        let mut next = 0;
        if volume.is_empty() || volume.len() % 4100 != 0 {
            return Err("Linux root image");
        }
        if let Some(cache) = &relay {
            cache.validate(volume)?;
        }
        for block in volume.chunks_exact(4100) {
            let i = u32::from_le_bytes(block[..4].try_into().unwrap()) as u64;
            if i < next || i >= SMALL / PAGE {
                return Err("Linux root bounds");
            }
            next = i + 1;
            // SAFETY: each page in the volume is initialized at most once.
            unsafe {
                ptr::copy_nonoverlapping(
                    block[4..].as_ptr(),
                    (machine::DIRECT + base + i * PAGE) as *mut u8,
                    4096,
                )
            }
        }
    }
    let modules = (2..=N as u32).map(|id| part(&mut p).map(|v| (id, v)));
    let (mut tables, entries, approved) = stage(boot, region, layout, &index, modules, true)?;
    if !p.is_empty() {
        return Err("trailing Linux module");
    }
    let mut alias = [0; 128];
    fabric::inherit(&mut tables, &mut alias)?;
    let state = State {
        relay,
        reverse,
        returned: false,
        aio_wait: false,
        park,
        words: (words && file.node == 2).then(wait::Words::new),
        notified: false,
        sealed: None,
        root: tables.root,
        low: tables.low,
        native: native.root,
        empty: native.low,
        alias,
        started: false,
        done: false,
        closed: false,
        op: 1,
        reply: None,
        staged: false,
        message: [0; 176],
        result: Err("inactive"),
    };
    let mut boot_id = [0u8; 16];
    crate::sources::initialize(boot)?;
    crate::sources::random(&mut boot_id).map_err(|_| "Linux entropy")?;
    let scale = boot.clock_scale();
    for pa in (base..base + bytes).step_by((2 * M) as usize) {
        native.withdraw_ram(pa)?;
    }
    let host = publish(
        tables,
        layout,
        entries,
        approved,
        scale,
        boot_id,
        true,
        Some(file),
        Some(r),
    );
    machine::activate(native.root, native.low);
    host?;
    *STEP.lock() = Some(state);
    Ok(())
}

pub(crate) fn dispatch(op: u64, p: &mut Packet, input: bool) -> Check<u64> {
    let mut guard = STEP.lock();
    let s = guard.as_mut().ok_or("no Linux grant")?;
    if s.closed {
        return Err("Linux retired");
    }
    s.message = *p;
    // SAFETY: the Native provider stack cannot cross this boundary. STEP
    // serializes the full switch. Both roots map the kernel image, including
    // the private stack and the kernel-owned message in State.
    unsafe {
        switch(
            core::ptr::addr_of_mut!(STACK.0)
                .cast::<u8>()
                .add(128 * 1024) as u64,
            s,
            op,
            input,
        );
    }
    *p = s.message;
    let result = s.result;
    if result.is_err() {
        s.closed = true
    }
    result
}

#[repr(align(4096))]
struct Stack([u8; 128 * 1024]);
static mut STACK: Stack = Stack([0; 128 * 1024]);

#[unsafe(naked)]
unsafe extern "C" fn switch(top: u64, s: &mut State, op: u64, input: bool) {
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "push r12","mov r12,rsp","mov rsp,rdi","mov rdi,rsi","mov rsi,rdx","mov rdx,rcx",
        "call {run}","mov rsp,r12","pop r12","ret",run=sym run
    );
    #[cfg(target_arch = "riscv64")]
    core::arch::naked_asm!(
        "addi sp,sp,-16","sd ra,0(sp)","sd s0,8(sp)","mv s0,sp","mv sp,a0",
        "mv a0,a1","mv a1,a2","mv a2,a3","call {run}","mv sp,s0",
        "ld ra,0(sp)","ld s0,8(sp)","addi sp,sp,16","ret",run=sym run
    );
    #[cfg(target_arch = "loongarch64")]
    core::arch::naked_asm!(
        "addi.d $sp,$sp,-16","st.d $ra,$sp,0","st.d $s0,$sp,8","move $s0,$sp","move $sp,$a0",
        "move $a0,$a1","move $a1,$a2","move $a2,$a3","bl {run}","move $sp,$s0",
        "ld.d $ra,$sp,0","ld.d $s0,$sp,8","addi.d $sp,$sp,16","jr $ra",run=sym run
    );
    #[cfg(target_arch = "aarch64")]
    core::arch::naked_asm!(
        "stp x19,x30,[sp,#-16]!",
        "mov x19,sp",
        "mov sp,x0",
        "mov x0,x1",
        "mov x1,x2",
        "mov x2,x3",
        "bl {run}",
        "mov sp,x19",
        "ldp x19,x30,[sp],#16",
        "ret",
        run=sym run
    )
}

extern "C" fn run(s: &mut State, op: u64, input: bool) {
    let Some(host) = HOST.get() else {
        s.result = Err("Linux host");
        return;
    };
    if machine::stop_timer().is_err() {
        s.result = Err("Linux timer");
        return;
    }
    machine::activate(s.root, s.low);
    fabric::switch_alias(&mut s.alias);
    let mut packet = s.message;
    s.result = s.step(host, op, &mut packet, input);
    s.message = packet;
    host.vm.lock().retire_user();
    fabric::switch_alias(&mut s.alias);
    machine::activate(s.native, s.empty);
}

// Bind a blocked Linux continuation to the session, thread, trap
// sequence and all register state, including the rewound syscall PC.
fn park_request(frame: &Packet) -> [u64; 8] {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for word in frame {
        digest.update(word.to_le_bytes());
    }
    let mut request = [u64::MAX, frame[0], frame[1], frame[7], 0, 0, 0, 0];
    for (dst, chunk) in request[4..]
        .iter_mut()
        .zip(digest.finalize().chunks_exact(8))
    {
        *dst = u64::from_le_bytes(chunk.try_into().unwrap());
    }
    request
}

impl State {
    fn step(&mut self, h: &Host, op: u64, p: &mut Packet, input: bool) -> Check<u64> {
        let file = h.approved_file.as_ref().ok_or("Linux grant")?;
        let executor = (file.node == 2) != self.reverse;
        let mut guard = h.remote.lock();
        let r = guard.as_mut().ok_or("remote grant")?;
        if let Some((slot, request)) = self.sealed {
            if op != 0x231 || !input || r.pending || park_request(p) != request {
                return Err("blocked continuation mismatch");
            }
            let mut users = CONTEXTS.lock();
            let u = &mut users[slot];
            if u.identity[0] != r.tid || u.frame.pc != 0 || u.saved != 0 {
                return Err("blocked slot changed");
            }
            u.frame = r.restore(p)?;
            self.sealed = None;
            self.returned = true;
            self.aio_wait = true;
            log(format_args!(
                "GLENDA:KEEP aio returned tid={} seq={} dispatch=blocked pc={:#x}",
                r.tid, r.seq, u.frame.pc
            ));
            return Ok(0);
        }
        if let Some(words) = self.words.as_mut() {
            if op == 0x231 && input && !r.pending && words.reply(p)? {
                return Ok(0);
            }
            if !words.ready() || op == 0x232 && !words.empty() {
                return Err("wait pending");
            }
        }
        match op {
            0x230 if !self.started => {
                for &[from, to, mask] in h.approved.iter() {
                    if !matches!(to, BLK | NET | SYSTEM) || from == 15 && to == NET {
                        METHOD[from as usize][to as usize].store(mask, Relaxed)
                    }
                }
                h.vm.lock().claim(file.manager)?;
                if executor && self.reverse {
                    if r.web {
                        h.vm.lock().initialize_cohort(file)?;
                    } else {
                        r.map(&mut h.vm.lock(), file)?;
                    }
                }
                if !executor {
                    if h.call(7, 1, [file.manager, 0, 0, 0]) != 0 {
                        return Err("embedded console");
                    }
                    if h.call(5, 1, [0; 4]) != 0 || h.call(4, 1, [0; 4]) != 2 {
                        return Err("embedded root mount");
                    }
                }
                self.started = true;
                Ok(0)
            }
            0x231
                if self.started
                    && input
                    && self.relay.is_some()
                    && r.pending
                    && self.reply.is_none() =>
            {
                if !self.reverse || self.reply.is_some() || self.returned || !r.web && r.seq != 1 {
                    return Err("unexpected CPU reply");
                }
                let f = r.restore(p)?;
                if !r.web
                    && f.regs[machine::NUMBER] != (if machine::MACHINE == 62 { 0 } else { 63 })
                {
                    return Err("expected Linux read");
                }
                self.reply = Some(*p);
                self.owner(h, r, p)
            }
            0x231 if self.started && input && self.relay.is_some() => {
                // sendfile may fill the socket before the aio thread has
                // notified the worker. Hold the first upstream read until
                // its next private wait has been dispatched on B.
                if r.web
                    && !self.aio_wait
                    && self
                        .relay
                        .as_ref()
                        .is_some_and(|relay| relay.wait_for_aio(p[0]))
                {
                    p[0] = (-11i64) as u64;
                    return Ok(4);
                }
                self.relay.as_mut().ok_or("no relay")?.request(h, p)
            }
            0x231 if self.started && !self.done && self.relay.is_some() => {
                if r.pending && !r.web || !self.relay.as_ref().is_some_and(relay::Relay::runnable) {
                    return Err("incomplete Linux file load");
                }
                self.owner(h, r, p)
            }
            0x231 if self.started && !self.done => {
                if executor {
                    return self.executor(h, r, file, p, input);
                }
                if input {
                    if !r.pending || self.reply.is_some() {
                        return Err("unsolicited Linux reply");
                    }
                    r.restore(p)?;
                    self.reply = Some(*p);
                }
                self.owner(h, r, p)
            }
            0x232
                if self.done
                    && (!self.reverse
                        || !r.pending && if r.web { self.returned } else { r.seq == 1 })
                    && self.relay.as_ref().is_some_and(relay::Relay::retired) =>
            {
                h.vm.lock().finish()?;
                if r.web {
                    h.vm.lock().close_cohort(file.node)?;
                }
                if h.call(7, 5, [file.manager, 0, 0, 0]) != 0 {
                    return Err("relay console close");
                }
                self.closed = true;
                log(format_args!("GLENDA:LINUX relay retired node=2"));
                Ok(0)
            }
            0x232
                if self.started
                    && self.relay.is_none()
                    && !r.pending
                    && r.seq != 0
                    && (self.done || executor)
                    && (!self.park || self.returned) =>
            {
                if executor && r.web {
                    h.vm.lock().drop_replica()?;
                } else if executor {
                    h.vm.lock()
                        .unmap(remote::DATA, file.bytes)
                        .map_err(|_| "Linux retire")?;
                }
                h.vm.lock().finish()?;
                if r.web {
                    h.vm.lock().close_cohort(file.node)?;
                }
                if !executor && h.call(7, 5, [file.manager, 0, 0, 0]) != 0 {
                    return Err("embedded console close");
                }
                self.closed = true;
                log(format_args!(
                    "GLENDA:LINUX retired node={} seq={}",
                    file.node, r.seq
                ));
                Ok(0)
            }
            _ => Err("Linux phase"),
        }
    }

    fn executor(
        &mut self,
        h: &Host,
        r: &mut Remote,
        file: &FilePermit,
        p: &mut Packet,
        input: bool,
    ) -> Check<u64> {
        let mut vm = h.vm.lock();
        let mut users = CONTEXTS.lock();
        let f = &mut users[1].frame;
        if self.park && self.aio_wait {
            if !input || self.returned || r.pending || p[8..].iter().any(|v| *v != 0) {
                return Err("unexpected blocked handoff");
            }
            // A retained the stopped frame. Linux restarts an interrupted
            // wait by retrying the syscall instruction in the original ISA.
            f.pc = f.pc.checked_sub(TRAP_BYTES).ok_or("blocked PC")?;
            let stopped = r.packet(f);
            if park_request(&stopped) != p[..8] {
                return Err("blocked frame changed");
            }
            *p = stopped;
            *f = EMPTY.frame;
            self.returned = true;
            log(format_args!(
                "GLENDA:KEEP A yielded blocked tid={} seq={} pc={:#x}",
                r.tid, r.seq, p[2]
            ));
            return Ok(1);
        }
        if input {
            if r.pending || self.reverse && !r.web && r.seq != 0 {
                return Err("Linux request active");
            }
            if r.web && p[0] == 0 {
                vm.import_cohort(file, p)?;
                return Ok(1);
            }
            if r.seq == 0 {
                if p[1] <= 1 {
                    return Err("Linux TID");
                }
                r.tid = p[1];
                if !r.web && !self.reverse {
                    r.map(&mut vm, file)?;
                }
                log(format_args!(
                    "GLENDA:LINUX executor epoch={}",
                    u64::from_le_bytes(file.record[24..32].try_into().unwrap())
                ));
            }
            r.seq = r.seq.checked_add(1).ok_or("Linux sequence")?;
            *f = r.restore(p)?;
            if r.web && !vm.ready_cohort(f.pc) {
                return Err("unbound worker PC");
            }
            r.pending = true;
        }
        if !r.pending {
            return Err("Linux request missing");
        }
        let root = vm.resume_root();
        machine::arm_timer(machine::ticks() + h.scale.hz() / 1000)?;
        // SAFETY: the only runnable frame and shared data mapping belong to
        // this validated continuation. No other CPU runs the guest.
        let trap = unsafe { tasks::run(f, root) };
        machine::stop_timer()?;
        match trap {
            Trap::Timer => Ok(0),
            Trap::Syscall => {
                *p = r.packet(f);
                r.restore(p)?;
                r.pending = false;
                if self.park {
                    self.notified |= f.regs[machine::NUMBER] == SYS_WRITE;
                    self.aio_wait = self.notified
                        && f.regs[machine::NUMBER] == SYS_FUTEX
                        && f.regs[machine::INPUTS[1]] == 128;
                }
                log(format_args!(
                    "GLENDA:REMOTE syscall tid={} seq={} nr={}",
                    r.tid,
                    r.seq,
                    f.regs[machine::NUMBER]
                ));
                Ok(1)
            }
            other => {
                log(format_args!(
                    "GLENDA:LINUX executor trap={other:?} pc={:#x}",
                    f.pc
                ));
                Err("Linux executor trap")
            }
        }
    }

    fn owner(&mut self, h: &Host, r: &mut Remote, p: &mut Packet) -> Check<u64> {
        // A can run another runnable Linux context while B owns the
        // worker. Hold the next local syscall at the trap until B has
        // stopped. Only A can then change the address space or FD table.
        if r.web && r.pending && self.reply.is_none() && self.op == 2 {
            return Ok(0);
        }
        // The relay does not advance the owner while A has the child.
        // Reattach its syscall to the selected slot before scheduling again.
        let result = if self.staged || self.reverse && !r.web && r.pending && self.reply.is_some() {
            0
        } else {
            let current = h.slot.load(Relaxed) as usize;
            let wait = (self.returned || self.notified) && !self.aio_wait && self.op == 2 && {
                let users = CONTEXTS.lock();
                let u = &users[current];
                u.identity[0] == r.tid
                    && u.frame.regs[machine::NUMBER] == SYS_FUTEX
                    && u.frame.regs[machine::INPUTS[1]] == 128
            };
            let trap_pc = if self.park && wait {
                Some(CONTEXTS.lock()[current].frame.pc)
            } else {
                None
            };
            h.transfer(false);
            let res = h.call(ENV, self.op, [0; 4]);
            h.transfer(true);
            if let Some(pc) = trap_pc {
                let mut users = CONTEXTS.lock();
                let u = &mut users[current];
                if !matches!(res, 0 | 2)
                    || u.identity[0] != r.tid
                    || u.frame.pc.checked_add(TRAP_BYTES) != Some(pc)
                    || u.frame.regs[machine::NUMBER] != SYS_FUTEX
                    || u.frame.regs[machine::INPUTS[1]] != 128
                {
                    return Err("private futex did not block");
                }
                // No scheduling or relay operations until A has retired
                // and delivered this exact continuation. Only the local
                // Linux wait registration and a commitment remain here.
                let request = park_request(&r.packet(&u.frame));
                log(format_args!(
                    "GLENDA:KEEP B sealed blocked tid={} seq={} pc={:#x} key={:#x}",
                    r.tid,
                    r.seq,
                    u.frame.pc,
                    u.frame.regs[machine::INPUTS[0]]
                ));
                u.frame = EMPTY.frame;
                self.sealed = Some((current, request));
                self.staged = res == 0;
                self.op = 3;
                p.fill(0);
                p[..8].copy_from_slice(&request);
                return Ok(3);
            }
            if wait {
                self.aio_wait = true;
            }
            res
        };
        self.op = 3;
        match result {
            0 => (),
            1 if !r.pending && (r.seq != 0 || self.relay.is_some()) => {
                self.done = true;
                return Ok(2);
            }
            2 => return Ok(0),
            n => {
                log(format_args!("GLENDA:LINUX dispatch={n}"));
                return Err("Linux environment");
            }
        }
        let slot = h.slot.load(Relaxed) as usize;
        let mut vm = h.vm.lock();
        let mut users = CONTEXTS.lock();
        self.staged = false;
        if users[slot].root != vm.root() || users[slot].saved != 0 {
            return Err("Linux slot");
        }
        if self.words.as_ref().is_some_and(|q| q.blocked(slot)) {
            return Ok(0);
        }
        if r.web
            && !self.returned
            && slot > 1
            && (r.tid == 0 && users[1..slot].iter().any(|c| c.root == users[slot].root)
                || users[slot].identity[0] == r.tid)
        {
            if r.pending {
                if let Some(q) = self.reply.take() {
                    users[slot].frame = r.restore(&q)?;
                    // The controller retires A before returning the first
                    // eventfd write. Subsequent dispatch stays local.
                    if self.park && users[slot].frame.regs[machine::NUMBER] == SYS_WRITE {
                        self.notified = true;
                    } else if self.reverse && users[slot].frame.regs[machine::NUMBER] == SYS_WRITE {
                        self.returned = true;
                        log(format_args!(
                            "GLENDA:KEEP aio returned tid={} seq={} dispatch=write",
                            r.tid, r.seq
                        ));
                    }
                    self.op = 2;
                    r.pending = false;
                }
                return Ok(0);
            }
            let file = h.approved_file.as_ref().ok_or("web policy")?;
            if vm.export_cohort(file, p)? {
                self.staged = true;
                return Ok(3);
            }
            self.staged = false;
            if !vm.ready_cohort(users[slot].frame.pc) {
                return Err("worker PC");
            }
            *p = r.prepare(&mut vm, &users[slot])?;
            r.pending = true;
            return Ok(1);
        }
        if !r.web
            && slot != 1
            && users[slot].root == users[1].root
            && (self.relay.is_none() || self.reverse && (r.seq == 0 || r.pending))
        {
            if r.pending {
                if let Some(packet) = self.reply.take() {
                    if r.tid != users[slot].identity[0] {
                        return Err("Linux stale thread");
                    }
                    users[slot].frame = r.restore(&packet)?;
                    if self.reverse {
                        log(format_args!(
                            "GLENDA:KEEP CPU returned tid={} seq={} dispatch=read",
                            r.tid, r.seq
                        ));
                    }
                    r.pending = false;
                    self.op = 2;
                }
                return Ok(0);
            }
            *p = r.prepare(&mut vm, &users[slot])?;
            r.pending = true;
            return Ok(1);
        }
        let parallel = r.web
            && r.pending
            && self.reply.is_none()
            && users
                .iter()
                .any(|u| u.identity[0] == r.tid && u.root == vm.root());
        let tid = users[slot].identity[0];
        let f = &mut users[slot].frame;
        machine::arm_timer(machine::ticks() + h.scale.hz() / 1000)?;
        let root = vm.resume_root();
        // SAFETY: the Linux scheduler selected this frame and address space.
        let trap = unsafe { tasks::run(f, root) };
        machine::stop_timer()?;
        if parallel {
            log(format_args!(
                "GLENDA:LINUX local tid={tid} while pending tid={} seq={}",
                r.tid, r.seq
            ));
        }
        match trap {
            Trap::Syscall => {
                if let Some(words) = self.words.as_mut()
                    && words.trap(slot, tid, f, &mut vm, p)?
                {
                    self.op = 3;
                    return Ok(3);
                }
                self.op = 2;
                if let Some(relay) = self.relay.as_mut() {
                    if relay.fault(tid, f, p)? {
                        return Ok(3);
                    }
                    let accept = if machine::MACHINE == 62 { 43 } else { 202 };
                    if f.regs[machine::NUMBER] == accept {
                        relay.accepting = true;
                        return Ok(5);
                    }
                }
            }
            Trap::Timer => (),
            Trap::Fault {
                address,
                write: true,
                execute: false,
            } => {
                let copied = vm.cow(address & !(PAGE - 1)).map_err(|_| "Linux cow")?;
                if self.park && self.returned && copied {
                    log(format_args!(
                        "GLENDA:KEEP B copied tid={tid} address={address:#x}"
                    ));
                }
            }
            _ => {
                log(format_args!("GLENDA:LINUX pc={:#x} {trap:?}", f.pc));
                return Err("Linux user trap");
            }
        }
        Ok(0)
    }
}
