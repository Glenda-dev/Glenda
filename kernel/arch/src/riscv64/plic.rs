//! Exclusive boot RNG and root volume routes. Queue ownership, completion checks
//! and DMA retirement remain with sources. No interrupt enters a guest.
use core::arch::asm;
use glenda_boot_options::hardware::{Inventory, MMIO, Plic};
use glenda_interrupt::plic::{self, Registers};

type Result<T> = core::result::Result<T, &'static str>;
struct Controller(Plic);
fn read(addr: u64) -> u32 {
    // SAFETY: Private helpers only access aligned words within the checked
    // boot inventory. Access the route only on the original supervisor root.
    unsafe { (addr as *const u32).read_volatile() }
}
fn write(addr: u64, value: u32) {
    // SAFETY: As for read. The boot hart exclusively owns the selected route.
    unsafe { (addr as *mut u32).write_volatile(value) }
}
impl Registers for Controller {
    fn priority(&self, id: u32) -> u32 {
        read(self.0.priority.va + 4 * u64::from(id))
    }
    fn set_priority(&self, id: u32, v: u32) {
        write(self.0.priority.va + 4 * u64::from(id), v)
    }
    fn enable(&self, w: u32) -> u32 {
        read(self.0.enable.va + 4 * u64::from(w))
    }
    fn set_enable(&self, w: u32, v: u32) {
        write(self.0.enable.va + 4 * u64::from(w), v)
    }
    fn threshold(&self) -> u32 {
        read(self.0.context.va)
    }
    fn set_threshold(&self, v: u32) {
        write(self.0.context.va, v)
    }
    fn claim(&self) -> u32 {
        read(self.0.context.va + 4)
    }
    fn complete(&self, id: u32) {
        write(self.0.context.va + 4, id)
    }
    fn fence(&self) {
        // SAFETY: Order all PLIC and transport MMIO on this hart.
        unsafe { asm!("fence iorw, iorw", options(nostack)) }
    }
}

use glenda_core::{
    cspace::Space,
    invoke::{INVOKE, Reply, Request, UNSUPPORTED},
    ipc::{Notification, Wait},
    irq::{Hardware, IRQ, QUARANTINED, Source},
};
type Hw<T> = core::result::Result<T, i64>;

struct Line {
    plic: Plic,
    irq: u32,
    device: u64,
    route: Option<plic::Route<Controller>>,
    binding: u64,
    completed: bool,
}
impl Line {
    fn checked(&mut self, id: u64, binding: u64) -> Hw<&mut plic::Route<Controller>> {
        if id != u64::from(self.irq) || binding != self.binding {
            return Err(QUARANTINED);
        }
        self.route.as_mut().ok_or(QUARANTINED)
    }
}
impl Hardware for Line {
    fn online(&self, cpu: u64) -> bool {
        cpu == self.plic.hart
    }
    fn bind(&mut self, id: u64, cpu: u64, trigger: u64, binding: u64) -> Hw<()> {
        if self.route.is_some() || !self.online(cpu) || id != u64::from(self.irq) || trigger != 2 {
            return Err(UNSUPPORTED);
        }
        self.route = Some(
            plic::Route::bind_masked(Controller(self.plic), self.plic.ndev, self.irq)
                .map_err(|_| QUARANTINED)?,
        );
        self.binding = binding;
        Ok(())
    }
    fn enable(&mut self, id: u64, binding: u64) -> Hw<bool> {
        self.checked(id, binding)?
            .mask(false)
            .map_err(|_| QUARANTINED)?;
        // The first assertion is delivered through the supervisor vector.
        // A level reasserted during acknowledgement also needs a real claim.
        if read(self.device + 0x60) & 3 == 0 {
            return Ok(false);
        }
        self.checked(id, binding)?.claim().map_err(|_| QUARANTINED)
    }
    fn mask(&mut self, id: u64, binding: u64) -> Hw<()> {
        self.checked(id, binding)?
            .mask(true)
            .map_err(|_| QUARANTINED)
    }
    fn eoi(&mut self, id: u64, binding: u64) -> Hw<()> {
        self.checked(id, binding)?;
        let status = read(self.device + 0x60) & 3;
        if status != 0 {
            write(self.device + 0x64, status)
        }
        self.completed |= status & 1 != 0;
        self.checked(id, binding)?
            .complete()
            .map_err(|_| QUARANTINED)
    }
    fn drain(&mut self, id: u64, binding: u64) -> Hw<()> {
        if read(self.device + 0x60) & 3 != 0 {
            return Err(QUARANTINED);
        }
        self.checked(id, binding)?.drain().map_err(|_| QUARANTINED)
    }
    fn route(&mut self, _: u64, _: u64, _: u64, _: u64) -> Hw<()> {
        Err(UNSUPPORTED)
    }
    fn unbind(&mut self, id: u64, binding: u64) -> Hw<()> {
        self.checked(id, binding)?;
        self.route
            .take()
            .ok_or(QUARANTINED)?
            .retire()
            .map_err(|_| QUARANTINED)
    }
}

// A private projection of this one validated boot device. No GBI1 grant,
// ordinary principal, DMA buffer, or queue is exported by the adapter.
const OWNER: u64 = 1;
const SOURCE: u64 = 1;
const NOTIFY: u64 = 2;
const EVENT: u64 = 1;
pub(crate) struct Route {
    line: Line,
    source: Source,
    space: Space<2>,
    notification: Notification<1>,
    binding: u64,
    seq: u64,
}
pub(crate) fn install(hw: &Inventory, hart: u64) -> Result<Option<Route>> {
    bind(hw, hart, 0, 2, 4)
}

fn bind(
    hw: &Inventory,
    hart: u64,
    index: usize,
    slot: usize,
    device_id: u16,
) -> Result<Option<Route>> {
    let (Some(p), Some(device)) = (hw.controller(index, hart), hw.devices[slot]) else {
        return Ok(None);
    };
    if device.irq == 0 || device.transport != MMIO {
        return Ok(None);
    }
    hw.check()?;
    if p.hart != hart
        || u64::from(device.id) != u64::from(device_id)
        || device.regions[0].bytes < 0x68
    {
        return Err("invalid interrupt binding");
    }
    if hw
        .devices
        .iter()
        .enumerate()
        .any(|(i, d)| i != slot && d.is_some_and(|v| v.irq == device.irq))
    {
        return Err("shared PLIC interrupt");
    }
    let enabled: u64;
    // SAFETY: The boot hart runs in supervisor mode with interrupts masked.
    unsafe { asm!("csrr {}, sstatus",out(reg)enabled,options(nostack)) }
    if enabled & 2 != 0 {
        return Err("interrupts enabled during PLIC setup");
    }
    let id = u64::from(device.irq);
    let oid = 0x504c_4943_0000_0000 | id;
    let notify = 0x504c_4e00_0000_0000 | ((slot as u64) << 32) | id;
    let mut space = Space::new(1);
    space
        .install(SOURCE, oid, 4, IRQ, true)
        .map_err(|_| "PLIC CSpace")?;
    space
        .install(NOTIFY, notify, 7, (1 << 12) | (1 << 13), true)
        .map_err(|_| "PLIC Notification")?;
    let mut route = Route {
        space,
        source: Source::new(oid, id, 1, 1 << 2).map_err(|_| "PLIC source")?,
        line: Line {
            plic: p,
            irq: device.irq,
            device: device.regions[0].va,
            route: None,
            binding: 0,
            completed: false,
        },
        notification: Notification::new(notify),
        binding: 0,
        seq: 0,
    };
    let Reply(0, binding, 0) = route.call(0x420, [NOTIFY, EVENT, hart, 2]) else {
        return Err("PLIC IrqBind");
    };
    route.binding = binding;
    if route.call(0x421, [binding, 0, 0, 0]) != Reply(0, 0, 0) {
        return Err("PLIC IrqEnable");
    }
    Ok(Some(route))
}

// Deliver an already pending supervisor external interrupt through a
// one-shot vector. The hard handler masks delivery and records only the
// cause. The driver performs claim and completion back on its own stack.
fn external() -> bool {
    let cause: u64;
    // SAFETY: SIE is clear on entry and SEIE is the only enabled source
    // inside this register-only window. Preserve trap state before returning.
    unsafe {
        asm!(
            "csrr t0, sstatus",
            "csrr t1, stvec",
            "csrr t2, sie",
            "csrr t3, sepc",
            "csrr t4, scause",
            "csrr t5, stval",
            "li t6, 512",
            "csrw sie, t6",
            "lla t6, 2f",
            "csrw stvec, t6",
            "li t6, 0",
            "csrsi sstatus, 2",
            "nop",
            "csrci sstatus, 2",
            "j 3f",
            ".balign 4",
            "2:",
            "csrr t6, scause",
            "bltz t6, 4f",
            "j glenda_riscv64_fault_vector",
            "4:",
            "csrw sie, zero",
            "sret",
            "3:",
            "csrw stvec, t1",
            "csrw sie, t2",
            "csrw sepc, t3",
            "csrw scause, t4",
            "csrw stval, t5",
            "csrw sstatus, t0",
            out("t0")_,out("t1")_,out("t2")_,out("t3")_,out("t4")_,out("t5")_,out("t6")cause,
            options(nostack));
    }
    cause == ((1 << 63) | 9)
}
impl Route {
    fn call(&mut self, method: u64, args: [u64; 4]) -> Reply {
        self.source.invoke(
            &mut self.space,
            OWNER,
            Request {
                number: INVOKE,
                handle: SOURCE,
                method,
                args,
            },
            &mut self.notification,
            EVENT,
            &mut self.line,
        )
    }
    fn cut(&mut self, method: u64) -> Result<Reply> {
        let Reply(-16, t, 0) = self.call(method, [self.binding, 0, 0, 0]) else {
            return Err("PLIC ticket");
        };
        self.source
            .progress(&mut self.space, &mut self.line)
            .map_err(|_| "PLIC progress")?;
        self.space.finish_reply(OWNER, t).map_err(|_| "PLIC Finish")
    }
    pub(crate) fn retire(self) -> Result<()> {
        self.drain(true)
    }
    fn drain(mut self, report: bool) -> Result<()> {
        if self.cut(0x423)? != Reply(0, self.seq, 0)
            || self.cut(0x425)? != Reply(0, 0, 0)
            || self.line.route.is_some()
        {
            return Err("PLIC unconfirmed hardware drain");
        }
        if report {
            crate::platform::detail(format_args!(
                "GLENDA:PLIC_RETIRED irq={} seq={} mask=drained unbind=restored",
                self.line.irq, self.seq
            ));
        }
        Ok(())
    }
    pub(crate) fn receive(&mut self, _hz: u64) -> Result<bool> {
        let b = self.binding;
        for _ in 0..4096 {
            let sip: u64;
            // SAFETY: Read only the supervisor interrupt-pending CSR.
            unsafe { asm!("csrr {}, sip",out(reg)sip,options(nostack)) }
            if sip & 512 == 0 {
                core::hint::spin_loop();
                continue;
            }
            self.deliver()?;
            for _ in 0..4 {
                self.confirm()?;
                match self.call(0x422, [b, self.seq, 1, 0]) {
                    Reply(0, seq, 0) if seq == self.seq => return Ok(self.line.completed),
                    Reply(0, seq, 1) if seq == self.seq + 1 => continue,
                    _ => return Err("PLIC IrqAck"),
                }
            }
            return Err("PLIC level still asserted");
        }
        Ok(false)
    }
}

impl Route {
    fn deliver(&mut self) -> Result<()> {
        let id = u64::from(self.line.irq);
        let b = self.binding;
        if !external() {
            return Err("PLIC external vector");
        }
        if !self
            .line
            .checked(id, b)
            .map_err(|_| "PLIC owner")?
            .claim()?
        {
            return Err("PLIC missing claim");
        }
        self.line.completed = false;
        self.source
            .interrupt(&self.space, &mut self.notification, b, &mut self.line)
            .map_err(|_| "PLIC delivery")?;
        Ok(())
    }

    fn confirm(&mut self) -> Result<()> {
        let b = self.binding;
        let Ok(Wait::Ready(Reply(0, EVENT, _))) =
            self.notification
                .wait(&self.space, NOTIFY, self.seq + 1, EVENT, 0, 0)
        else {
            return Err("PLIC notification");
        };
        self.seq += 1;
        if self.call(0x426, [b, 0, 0, 0]) != Reply(0, self.seq, 3) {
            return Err("PLIC IrqStatus");
        }
        Ok(())
    }
}

#[path = "plic/volume.rs"]
pub(crate) mod volume;

#[path = "plic/owner.rs"]
pub(crate) mod owner;
