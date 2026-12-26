//! Single-boot supervisor of a sealed Chimera management module. The
//! management image is distinct from the approved device/VCPU monitor.
//! Only scalar plan facts cross the boundary. In particular no gate,
//! physical address, CSpace/admin handle or payload data is mapped to EL0.
use super::*;
use crate::{
    paging::USER,
    tasks::{self, Frame, Trap},
};
use sha2::{Digest, Sha256};

const USER_BASE: u64 = 0x1000_0000;
use glenda_core::carrier::user_module::{Exports, Grant as InstalledGrant, Layout, UserModule};
use glenda_module::assembly::{self, Grant, Installed, Instance, Module, Start, chimera};

const STACK: u64 = BIG + PAGE;
const STACK_LEN: u64 = 65536;
const GNA: u64 = BIG + 0x18000;
const TX: u64 = 2 * BIG;

#[unsafe(naked)]
unsafe extern "C" fn denied() {
    core::arch::naked_asm!("mov x0,#-13", "mov x1,xzr", "mov x2,xzr", "ret")
}

#[unsafe(naked)]
unsafe extern "C" fn enter_kernel(pc: u64, sp: u64, tls: u64, args: *const u64) -> u64 {
    core::arch::naked_asm!(
        "stp x19,x20,[sp,#-32]!",
        "str x30,[sp,#16]",
        "mov x19,sp",
        "mrs x20,tpidr_el0",
        "mov x16,x0",
        "mov sp,x1",
        "msr tpidr_el0,x2",
        "ldp x0,x1,[x3]",
        "ldp x2,x3,[x3,#16]",
        "blr x16",
        "msr tpidr_el0,x20",
        "mov sp,x19",
        "ldr x30,[sp,#16]",
        "ldp x19,x20,[sp],#32",
        "ret",
    )
}
enum Owner {
    Kernel(Hosted, Exports),
    User(UserModule, Frame),
}

mod inventory;
use crate::leaf::rescue::Service as Execution;
use glenda_core::carrier::user_module::WorkerLink;
mod access;
mod tool;
pub(super) use tool::capture;
mod partition;
fn payload<'a>(boot: &'a BootInfo<'_>, id: u32, kind: u16) -> Result<&'a [u8]> {
    let item = boot
        .modules()
        .find(|m| m.id == id && m.kind == kind)
        .ok_or("indexed payload")?;
    leaf::file(boot, item)
}

fn install<const N: usize>(
    stage: &mut [u8],
    module: Module<'_>,
    plan: Instance,
    base: u64,
    l: &chimera::Layout,
    bindings: [InstalledGrant; N],
) -> Result<()> {
    let user = module.contract.mode == 1;
    let grants = bindings.map(|(kind, index, handle, rights, binding_gen)| Grant {
        kind,
        class: 6,
        index,
        handle,
        rights,
        binding_gen,
    });
    let start = Start {
        instance: if module.id == 4 { 8 } else { 7 },
        generation: if module.id == 4 { 1 } else { 3 },
        table: base + l.table as u64,
        metadata: base + l.metadata as u64,
        tls_base: if user { 0 } else { base + l.tls as u64 },
        tls_stride: if user { 0 } else { 256 },
    };
    let slot = stage
        .get_mut(l.start..l.start + 80 + 32 * N)
        .ok_or("manager start slot")?;
    start.write(slot, module, plan, l.description, &grants, |h| {
        grants
            .iter()
            .find(|g| g.handle == h)
            .map(|&grant| Installed {
                instance: start.instance,
                generation: start.generation,
                grant,
                admin: false,
            })
    })?;
    Ok(())
}

fn run_user(f: &mut Frame, initial: (u64, u64, [u64; 4]), root: u64, budget: u64) -> Result<()> {
    if f.pc == 0 {
        *f = Frame::new(initial.0, initial.1);
        f.regs[..4].copy_from_slice(&initial.2);
    }
    let start = machine::ticks();
    let deadline = start.checked_add(budget).ok_or("manager budget")?;
    machine::arm_timer(deadline)?;
    // SAFETY: The sole active permit owns this private user root. IRQ
    // and exception return select the empty root before reading the result.
    let trap = unsafe { tasks::run(f, root) };
    machine::stop_timer()?;
    if !matches!(trap, Trap::Syscall) {
        // Observe only on failure. This is the time after the vector returned
        // and the timer stopped, not the exact instant of interruption.
        let observed = machine::ticks();
        log(format_args!(
            "GLENDA:MANAGER trap={trap:?} pc={:#x} sp={:#x} start={start} deadline={deadline} observed={observed}",
            f.pc, f.sp()
        ));
        return Err("manager did not yield via SVC");
    }
    Ok(())
}
const SUBJECT: u64 = 1;
const AUDIT: u64 = 1;
const LAUNCH: u64 = 2;
const OPERATOR: u64 = 4;
const SUPERVISOR: u64 = 8;

pub(super) struct Manager {
    access_test:bool,
    root: u64,
    base: u64,
    pa: u64,
    layout: chimera::Layout,
    owner: Owner,
    provider: partition::Provider,
    execution: Execution,
    workers: Option<WorkerLink>,
    schedules: u64,
    win: u64,
    decision: u64,
    mailbox: u64,
    words: [u64; 32],
    seq: u64,
    calls: u64,
    budget: u64,
}
impl Manager {
    pub(super) fn load(
        boot: &BootInfo<'_>,
        root: Root<'_>,
        ram: &mut Ram,
        tables: &mut Tables,
        backend: u64,
        image: &[u8],
        aux: &[u8],
        cpus: u64,
        mut execution: Execution,
    ) -> Result<Self> {
        let mode = match root.get(b"etc/glenda/chimera.mode") {
            Ok(b"user\n") => 1,
            Ok(b"kernel\n") | Err(_) => 2,
            _ => return Err("unknown manager placement"),
        };
        let index = chimera::deployment::parse(payload(boot, 1, 2)?)?;
        if index.instance(4)?.plan != 10 + backend {
            return Err("wrong machine plan");
        }
        let module = index.module(5)?;
        let fat = payload(boot, 5, 1)?;
        let mut provider = partition::Provider::start(boot, &index, ram, tables)?;
        let user = mode == 1;
        let contract = module.contract;
        let snapshot = Sha256::digest(root.get(b"etc/glenda/chimera.snapshot")?);
        let services=Sha256::digest(root.get(b"etc/glenda/workers.snapshot")?);
        if u64::from(contract.mode)!=mode || !contract.exports().all(|x|x.snapshot==snapshot.as_slice()) ||
            !contract.imports().all(|x|matches!(x.target,assembly::Target::Service(v) if v.snapshot==if x.name=="workers"{services.as_slice()}else{snapshot.as_slice()})) {
            return Err("manager contract or IDL mismatch");
        }
        let base = if user { USER_BASE } else { SERVICE_VA + BIG };
        let task_root = if user {
            tables.private_root()?
        } else {
            tables.root
        };
        let pa = ram.take(3 * BIG, BIG)?;
        let win = boot.window_bytes();
        if win < PAGE || win > BIG / 2 {
            return Err("manager windows");
        }
        let direct = machine::DIRECT + pa;
        // SAFETY: The three fresh grants are private, zeroed and disjoint.
        // Stage excludes the stack, GNA, heap and windows.
        let stage = unsafe { core::slice::from_raw_parts_mut(direct as *mut u8, BIG as usize) };
        let l = chimera::inspect(
            contract,
            fat,
            index.development().then_some(boot.machine()),
            boot.machine(),
            Some(stage),
        )?;
        if boot.features() & l.description.required != l.description.required {
            return Err("manager core features");
        }
        let (code, ro, data) = (l.rx as u64, l.ro as u64, l.rw as u64);
        let physical = [pa, pa + BIG, pa + TX];
        let entry = base + l.entries[0] as u64;
        // SAFETY: Private initial RX storage, never live during calls.
        let rx = unsafe {
            core::slice::from_raw_parts_mut((direct + TX + win) as *mut u8, win as usize)
        };
        let mut workers = execution.workers.take().ok_or("execution receiver")?;
        let owner = if user {
            // SAFETY: The private initial GNA page is in the second grant.
            let gna = unsafe {
                core::slice::from_raw_parts_mut((direct + GNA) as *mut u8, PAGE as usize)
            };
            let layout = Layout {
                root: task_root,
                base,
                physical,
                code,
                ro,
                data,
                entry,
            };
            let mut m = UserModule::register(&mut INITIAL.lock(), boot, layout, rx, gna)
                .map_err(|_| "manager 0520")?;
            provider
                .link
                .bind_user(&mut m)
                .map_err(|_| "user view bind")?;
            let [life, view, x, y, z] = m.grants().map_err(|_| "manager user grants")?;
            let worker = workers
                .bind_user(&mut m)
                .map_err(|_| "manager user workers")?;
            install(
                stage,
                module,
                index.instance(4)?,
                base,
                &l,
                [life, view, worker, x, y, z],
            )?;
            Owner::User(m, Frame::new(0, 0))
        } else {
            let table = &mut stage[l.table..l.table + 48];
            table[..16].copy_from_slice(b"GHT1\x01\0\0\0\x30\0\0\0\0\0\0\0");
            table[16..].copy_from_slice(&l.description.runtime);
            let cfg = HostedConfig {
                code: [base, code],
                ro: [base + code, ro],
                data: [base + code + ro, data],
                stack: [base + STACK, STACK_LEN],
                tx: base + TX,
                rx: base + TX + win,
                tls: base + l.tls as u64,
                entry,
                invoke_va: denied as *const () as u64,
            };
            let mut m = Hosted::register(&mut INITIAL.lock(), boot, &cfg, physical, rx)
                .map_err(|_| "manager 040A")?;
            let mut exports = Exports::install(m.space_mut()).map_err(|_| "manager install")?;
            provider
                .link
                .bind_kernel(&mut m, &mut exports)
                .map_err(|_| "kernel view bind")?;
            let [view, x, y, z] = exports
                .grants(m.space_mut())
                .map_err(|_| "manager grants")?;
            let worker = workers
                .bind_kernel(&mut m, &exports)
                .map_err(|_| "manager workers")?;
            install(
                stage,
                module,
                index.instance(4)?,
                base,
                &l,
                [view, worker, x, y, z],
            )?;
            Owner::Kernel(m, exports)
        };
        machine::publish_code(direct, code);
        for n in 0..if user { 1 } else { 3 } {
            tables.withdraw_ram(pa + n * BIG)?;
        }
        let flags = if user { USER } else { 0 };
        for (offset, len, f) in [
            (0, code, 5),
            (code, ro, 1),
            (code + ro, data, 3),
            (STACK, STACK_LEN, 3),
            (TX, win, 3),
            (TX + win, win, 1),
        ] {
            tables.map(task_root, base + offset, pa + offset, len, flags | f, 0)?;
        }
        if user {
            tables.map(task_root, base + GNA, pa + GNA, PAGE, USER | 1, 0)?;
            tables.map(
                task_root,
                base + GNA + PAGE,
                pa + GNA + PAGE,
                PAGE,
                USER | 3,
                0,
            )?;
        }
        machine::activate(tables.root, tables.low);
        let mailbox = if user {
            direct + GNA + PAGE
        } else {
            base + l.tls as u64
        };
        let mut w = [0; 32];
        w[1] = SUBJECT;
        w[3] = 7;
        w[4] = 3;
        w[9..16].copy_from_slice(&[
            mode,
            backend,
            boot.machine() as u64,
            cpus,
            VM_BYTES,
            image.len() as u64,
            aux.len() as u64,
        ]);
        for (n, data) in [image, aux].into_iter().enumerate() {
            if !data.is_empty() {
                for (i, part) in Sha256::digest(data).chunks_exact(8).enumerate() {
                    w[16 + n * 4 + i] = u64::from_le_bytes(part.try_into().unwrap());
                }
            }
        }

        let mut m = Self {
            access_test:match root.get(b"etc/glenda/chimera.access"){
                Ok(b"scopes-v1\n")=>true,Ok(_)=>return Err("unknown access workload"),Err(_)=>false,
            },
            root: task_root,
            base,
            pa,
            layout: l,
            owner,
            provider,
            execution,
            workers: Some(workers),
            schedules: 0,
            win,
            decision: 0,
            mailbox,
            words: w,
            seq: 0,
            calls: 0,
            budget: boot.clock_hz().div_ceil(100),
        };
        if let Owner::User(host, _) = &mut m.owner {
            host.ready(&INITIAL.lock()).map_err(|_| "manager ready")?;
        }
        for method in 0..=2 {
            if m.enter(method)? != 0 {
                return Err("manager init");
            }
        }
        m.snapshot(1, 7)?;
        match root.get(b"etc/glenda/chimera.probe") {
            Ok(b"resources-v1\n") => m.resource_probe()?,
            Ok(_) => return Err("unknown resource workload"),
            Err(_) => (),
        }
        m.advance(1, SUPERVISOR, 0, 0, 0)?;
        if root.get(b"etc/glenda/chimera.client").is_err(){m.prepare()?;}
        let level = if user {
            0
        } else if machine::at_el2() {
            2
        } else {
            1
        };
        log(format_args!(
            "GLENDA:MANAGER mode={mode} el={level} admin=0 denied=2 backend={backend} machine={} cpus={cpus} devices=7 slices={} manager={:x} image={:x}",
            boot.machine(),
            fat[6],
            Sha256::digest(fat),
            Sha256::digest(image)
        ));
        Ok(m)
    }
    fn enter(&mut self, method: usize) -> Result<u64> {
        let args = [7, 3, method as u64];
        self.decision += 1;
        let d = self.decision;
        match &mut self.owner {
            Owner::Kernel(host, exports) => {
                exports
                    .grants(host.space_mut())
                    .map_err(|_| "manager capability")?;
                let en = host.enter(&INITIAL.lock()).map_err(|_| "manager enter")?;
                let a = match method {
                    0 => en.args,
                    6 => [32, self.mailbox + 256, 0, 0],
                    _ => [7, 3, method as u64, 0],
                };
                // SAFETY: The signed export and stack are mapped in this active permit.
                let result = unsafe {
                    enter_kernel(
                        self.base + self.layout.entries[method] as u64,
                        en.sp,
                        en.tls,
                        a.as_ptr(),
                    )
                };
                host.leave(&INITIAL.lock()).map_err(|_| "manager leave")?;
                Ok(result)
            }
            Owner::User(host, f) => {
                // SAFETY: Only this supervisor can write the stopped module's RX window.
                let rx = unsafe {
                    core::slice::from_raw_parts_mut(
                        (machine::DIRECT + self.pa + TX + self.win) as *mut u8,
                        self.win as usize,
                    )
                };
                if (1..=5).contains(&method) {
                    let mut flight = host
                        .begin(method as u64, args, rx)
                        .map_err(|_| "manager begin")?;
                    let initial = flight
                        .run(&INITIAL.lock(), self.root, d)
                        .map_err(|_| "manager flight")?;
                    run_user(f, initial, self.root, self.budget)?;
                    flight
                        .save(d, f.pc, f.regs[31])
                        .map_err(|_| "manager save")?;
                    flight
                        .complete(f.regs[1], f.regs[0])
                        .map_err(|_| "manager complete")?;
                    if host
                        .outcome(method as u64, args)
                        .map_err(|_| "manager outcome")?
                        != 0
                    {
                        return Err("manager lifecycle");
                    }
                } else {
                    rx[1024..2048].fill(0);
                    let initial = host
                        .run(&INITIAL.lock(), self.root, d)
                        .map_err(|_| "manager run")?;
                    run_user(f, initial, self.root, self.budget)?;
                    host.save(d, f.pc, f.regs[31]).map_err(|_| "manager save")?;
                    if f.regs[1] != 0 {
                        return Err("manager unexpected reply");
                    }
                }
                Ok(f.regs[0])
            }
        }
    }
    fn request(
        &mut self,
        op: u64,
        scope: u64,
        operation: u64,
        evidence: u64,
    ) -> Result<(u64, [u64; 4])> {
        let mut packet = self.words;
        packet[0] = op;
        packet[2] = scope;
        packet[5..8].copy_from_slice(&[self.seq, operation, evidence]);
        let reply = self.exchange(packet)?;
        self.calls += 1;
        Ok(reply)
    }
    fn exchange(&mut self, packet: [u64; 32]) -> Result<(u64, [u64; 4])> {
        let ptr = (self.mailbox + 256) as *mut [u64; 32];
        // SAFETY: Exclusive mailbox RAM, lent only during this invocation.
        unsafe { ptr.write_volatile(packet) };
        fence(Ordering::Release);
        let rc = self.enter(6)?;
        fence(Ordering::Acquire);
        // SAFETY: No active client remains after the synchronous return.
        let result = unsafe { ptr.read_volatile() };
        if result[..28] != packet[..28] {
            return Err("manager input changed");
        }
        Ok((rc, result[28..].try_into().unwrap()))
    }
    fn advance(
        &mut self,
        op: u64,
        scope: u64,
        operation: u64,
        evidence: u64,
        state: u64,
    ) -> Result<()> {
        let (rc, result) = self.request(op, scope, operation, evidence)?;
        let next = self.seq + u64::from(op != 1);
        if rc != 0 || result != [state, next, next, self.words[4]] {
            return Err("manager transition");
        }
        self.seq = next;
        Ok(())
    }
    fn prepare(&mut self)->Result<()>{
        let m=self;
        m.advance(2, LAUNCH, 0, 0, 1)?;
        if m.access_test {m.access_probe()?;}
        // Prove that neither an observation nor a request for an unissued
        // admin scope can start this particular approved instance.
        if m.request(3, AUDIT, 1, 0)?.0 != 2 || m.request(3, 16, 1, 0)?.0 != 2 {
            return Err("manager overgrant");
        }
        let (rc, result) = m.request(7, AUDIT, 0, 0)?;
        if rc != 0 || result != [1, 1, 1, 3] {
            return Err("manager status");
        }
        Ok(())
    }
    pub(super) fn start(&mut self) -> Result<()> {
        self.advance(3, OPERATOR, 1, 0, 2)
    }
    pub(super) fn observe(&mut self) -> Result<()> {
        if self.seq == 3 {
            return Ok(());
        }
        if self.seq != 2 {
            return Err("late execution observation");
        }
        self.advance(4, SUPERVISOR, 0, self.words[10], 3)?;
        log(format_args!("GLENDA:MANAGER running state_seq=3"));
        Ok(())
    }
    pub(super) fn retire(mut self, tables: &mut Tables) -> Result<()> {
        if self.seq != 3 {
            return Err("unobserved guest");
        }
        self.advance(5, OPERATOR, 2, 0, 6)?;
        self.advance(6, SUPERVISOR, 0, 1, 7)?;
        self.provider.close(&mut self.owner)?;
        let link = self.workers.take().ok_or("worker link")?;
        match &mut self.owner {
            Owner::Kernel(m, _) => link.release_kernel(m, &mut self.execution),
            Owner::User(m, _) => link.release_user(m, &mut self.execution),
        }
        .map_err(|_| "worker drain")?;
        log(format_args!(
            "GLENDA:EXECUTION transport=0510 calls={} closed=1",
            self.schedules
        ));
        for method in 3..=5 {
            if self.enter(method)? != 0 {
                return Err("manager finish");
            }
        }
        let user = self.base == USER_BASE;
        if user {
            machine::retire_user(self.root, tables.low);
        }
        let mut unmap = |off: u64, pa: u64, len: u64, flags: u32| -> Result<()> {
            let va = self.base + off;
            if !user {
                return tables.withdraw_exact(va, pa, len, flags);
            }
            for i in (0..len).step_by(PAGE as usize) {
                if tables
                    .lookup(self.root, va + i)
                    .map_err(|_| "manager leaf")?
                    .0
                    != machine::leaf(pa + i, USER | flags, 0, false)
                {
                    return Err("manager mapping changed");
                }
                tables
                    .set_leaf(self.root, va + i, 0)
                    .map_err(|_| "manager unmap")?;
            }
            Ok(())
        };
        let (code, ro, data) = (
            self.layout.rx as u64,
            self.layout.ro as u64,
            self.layout.rw as u64,
        );
        for (offset, len, f) in [
            (0, code, 5),
            (code, ro, 1),
            (code + ro, data, 3),
            (STACK, STACK_LEN, 3),
            (TX, self.win, 3),
            (TX + self.win, self.win, 1),
        ] {
            unmap(offset, self.pa + offset, len, f)?;
        }
        if user {
            unmap(GNA, self.pa + GNA, PAGE, 1)?;
            unmap(GNA + PAGE, self.pa + GNA + PAGE, PAGE, 3)?;
            tables
                .prune(self.root, machine::TOP, self.base, self.base + 3 * BIG)
                .map_err(|_| "manager prune")?;
            tables
                .recycle_root(self.root)
                .map_err(|_| "manager root recycle")?;
        }
        machine::activate(tables.root, tables.low);
        match self.owner {
            Owner::Kernel(mut m, exports) => {
                exports
                    .retire(m.space_mut())
                    .map_err(|_| "manager revoke")?;
                m.retire(&mut INITIAL.lock())
                    .map_err(|_| "manager 040A retire")?;
            }
            Owner::User(mut m, _) => m
                .retire(&mut INITIAL.lock())
                .map_err(|_| "manager 0520 retire")?,
        }
        for n in 0..if user { 1 } else { 3 } {
            tables.map(
                tables.root,
                machine::DIRECT + self.pa + n * BIG,
                self.pa + n * BIG,
                BIG,
                3,
                0,
            )?;
        }
        machine::activate(tables.root, tables.low);
        // SAFETY: No live permit, lease, or executable alias remains.
        unsafe {
            core::ptr::write_bytes(
                (machine::DIRECT + self.pa) as *mut u8,
                0,
                (3 * BIG) as usize,
            )
        };
        self.provider.retire(tables)?;
        log(format_args!(
            "GLENDA:MODULE mode={} registration={} grants={} lifecycle=1,2,3,4,5 retired=1",
            if user { 1 } else { 2 },
            if user { "0520" } else { "040A" },
            if user { 6 } else { 5 }
        ));
        log(format_args!(
            "GLENDA:MANAGER stopped state_seq=5 calls={} mappings=0",
            self.calls
        ));
        Ok(())
    }
}

impl Manager {
    pub(super) fn schedule(&mut self, op: u64, args: &[u64]) -> Result<[u64; 4]> {
        let link = self.workers.as_mut().ok_or("worker not bound")?;
        let (rc, values) = match &mut self.owner {
            Owner::Kernel(m, _) => link.call_kernel(m, &mut self.execution, op, args),
            Owner::User(m, _) => link.call_user(m, &mut self.execution, op, args),
        }
        .map_err(|e| {
            log(format_args!("execution op={op} transport={e}"));
            "execution transport"
        })?;
        if rc != 0 {
            log(format_args!("execution op={op} policy={rc}"));
            return Err("execution refusal");
        }
        self.schedules += 1;
        Ok(values)
    }
}
