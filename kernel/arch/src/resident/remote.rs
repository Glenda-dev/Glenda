//! Linux thread continuation trial. Only the owner runs Linux Persona. B
//! executes the stopped clone child's EL0 continuation on one approved RX
//! page with access to the same registered stack, TLS and data window.
//! The reserved mailbox is an internal test transport, never user mapped.
use super::*;
use crate::startup::fabric::{self, Permit, Window};
use core::sync::atomic::Ordering::{Acquire, Release};
use glenda_module::assembly::fabric::{APP, FilePermit};

pub(super) const TEXT: u64 = 0x410000;
pub(super) const DATA: u64 = 0x2000000;
const READY: u64 = 1;
const RUN: u64 = 2;
const RESULT: u64 = 3;
const EXIT: u64 = 4;
const DRAINED: u64 = 5;
type Check<T> = Result<T, &'static str>;
pub(super) type Packet = [u64; 176];
pub(super) struct Remote {
    code: [u8; 4096],
    epoch: u64,
    window: Option<Window>,
    pub(super) seq: u64,
    pub(super) pending: bool,
    pub(super) tid: u64,
    pub(super) web: bool,
}
impl Remote {
    pub fn new(code: &[u8], file: &FilePermit) -> Check<Self> {
        Self::controller(code, file, false)
    }
    pub(super) fn controller(code: &[u8], file: &FilePermit, web: bool) -> Check<Self> {
        if file.bytes != (if web { 126 } else { 2 }) << 20 || file.offset != 0 || file.access != 3 {
            return Err("remote layout");
        }
        Ok(Self {
            web,
            code: code.try_into().map_err(|_| "remote text page")?,
            epoch: u64::from_le_bytes(file.record[24..32].try_into().unwrap()),
            window: None,
            seq: 0,
            pending: false,
            tid: 0,
        })
    }
    fn page<T>(&self, f: impl FnOnce(&[AtomicU64; 512]) -> Check<T>) -> Check<T> {
        let w = self.window.as_ref().ok_or("remote not bound")?;
        let mut out = Err("remote alias");
        fabric::with_range(w, 0, PAGE, true, |p| {
            // SAFETY: one aligned page; no non-atomic loads while published.
            out = f(unsafe { &*p.cast::<[AtomicU64; 512]>() })
        })?;
        out
    }
    fn open(&mut self, file: &FilePermit) -> Check<()> {
        self.window = Some(fabric::shared(
            file.node,
            Permit {
                offset: APP - PAGE,
                bytes: PAGE,
                write: true,
                manager_epoch: file.manager,
                alloc_gen: file.allocation,
                join_gen: file.join,
            },
        )?);
        if file.node == 1 {
            self.page(|p| {
                p[1].store(self.epoch, Relaxed);
                p[0].store(READY, Release);
                Ok(())
            })?;
        }
        Ok(())
    }
    fn close(&mut self, node: u64) -> Check<()> {
        let w = self.window.take().ok_or("remote already detached")?;
        // SAFETY: Peer has stopped or published the final acknowledgement.
        // No user mapping or outstanding local alias ever held this window.
        unsafe { fabric::release(node, w) }
    }
    fn submit(&self, from: u64, to: u64, data: &Packet) -> Check<()> {
        self.page(|p| {
            if p[0].load(Acquire) != from || p[1].load(Relaxed) != self.epoch {
                return Err("remote phase");
            }
            for (slot, v) in p[2..].iter().zip(data) {
                slot.store(*v, Relaxed)
            }
            p[0].store(to, Release);
            Ok(())
        })
    }
    fn receive(&self, state: u64) -> Check<Option<Packet>> {
        self.page(|p| {
            if p[0].load(Acquire) != state {
                return Ok(None);
            }
            if p[1].load(Relaxed) != self.epoch {
                return Err("remote epoch");
            }
            Ok(Some(core::array::from_fn(|i| p[i + 2].load(Relaxed))))
        })
    }
    // Fixed little-endian private protocol. Re-encoding rejects nonzero
    // reserved slots, unused extension bytes and CPU-profile mismatches.
    pub(super) fn packet(&self, f: &Frame) -> Packet {
        let mut p = [0u64; 176];
        p[..5].copy_from_slice(&[self.seq, self.tid, f.pc, f.tls, f.flags]);
        p[7] = self.epoch;
        p[8..40].copy_from_slice(&f.regs);
        p[175] = machine::MACHINE.into();
        #[cfg(target_arch = "aarch64")]
        {
            p[5] = f.fpsr.into();
            p[6] = f.fpcr.into();
            p[40..104].copy_from_slice(f.fp.as_flattened());
        }
        #[cfg(target_arch = "x86_64")]
        {
            p[5] = f.gs;
            p[40..144].copy_from_slice(&f.xstate.0);
        }
        #[cfg(target_arch = "riscv64")]
        {
            p[5] = f.fcsr.into();
            p[40..72].copy_from_slice(&f.fp);
        }
        #[cfg(target_arch = "loongarch64")]
        {
            p[5] = f.fcsr.into();
            p[6] = u64::from_le_bytes(f.fcc);
            p[40..168].copy_from_slice(f.fp.as_flattened());
            p[168] = f.lasx;
        }
        p
    }

    pub(super) fn restore(&self, p: &Packet) -> Check<Frame> {
        let mut f = Frame::new(p[2], 0);
        f.tls = p[3];
        f.flags = p[4];
        f.regs.copy_from_slice(&p[8..40]);
        #[cfg(target_arch = "aarch64")]
        {
            f.fpsr = p[5] as u32;
            f.fpcr = p[6] as u32;
            f.fp.as_flattened_mut().copy_from_slice(&p[40..104]);
            if f.flags & !0xf0000000 != 0 || p[5] & !0xf800009f != 0 || p[6] & !0x07c00000 != 0 {
                return Err("remote PSTATE");
            }
        }
        #[cfg(target_arch = "x86_64")]
        {
            f.gs = p[5];
            f.xstate.0.copy_from_slice(&p[40..144]);
            let x = &f.xstate.0;
            if f.gs != 0
                || f.flags & !0x240fd7 != 0
                || x[64] & !7 != 0
                || x[65..72] != [0; 7]
                || x[3] as u32 & !0xffbf != 0
                || x[3] >> 32 > 0xffff
                || x[52..64] != [0; 12]
            {
                return Err("remote XSAVE");
            }
        }
        #[cfg(target_arch = "riscv64")]
        {
            f.fcsr = p[5] as u32;
            f.fp.copy_from_slice(&p[40..72]);
            if f.flags != 0 || f.regs[4] != f.tls || f.fcsr >> 5 > 4 || f.regs[0] != 0 {
                return Err("remote RV64 FP");
            }
        }
        #[cfg(target_arch = "loongarch64")]
        {
            f.fcsr = p[5] as u32;
            f.fcc = p[6].to_le_bytes();
            f.lasx = u64::from(machine::has_lasx());
            f.fp.as_flattened_mut().copy_from_slice(&p[40..168]);
            if f.flags != 0
                || f.regs[2] != f.tls
                || f.fcsr & !0x1f1f031f != 0
                || f.fcc.iter().any(|v| *v > 1)
                || f.lasx == 0 && f.fp.iter().any(|r| r[2..] != [0; 2])
            {
                return Err("remote LoongArch FP");
            }
        }
        let (insn, align) = match machine::MACHINE {
            62 => (1, 8),
            243 => (2, 16),
            _ => (4, 16),
        };
        if self.packet(&f) != *p
            || self.web
                && (!(65536..(1 << 38)).contains(&f.pc)
                    || !(65536..(1 << 38)).contains(&f.sp())
                    || !(65536..(1 << 38)).contains(&f.tls))
            || !self.web && !(TEXT..TEXT + PAGE).contains(&f.pc)
            || f.pc % insn != 0
            || !self.web && !(DATA..DATA + (2 << 20)).contains(&f.tls)
            || !self.web && !(DATA + 16..=DATA + (2 << 20)).contains(&f.sp())
            || f.sp() % align != 0
        {
            return Err("remote user context");
        }
        Ok(f)
    }
    pub fn select(&mut self, vm: &mut Vm, c: &mut Context) -> Check<bool> {
        if self.pending {
            let Some(packet) = self.receive(RESULT)? else {
                return Ok(false);
            };
            c.frame = self.restore(&packet)?;
            self.pending = false;
            return Ok(true);
        }
        let packet = self.prepare(vm, c)?;
        self.submit(if self.seq == 1 { READY } else { RESULT }, RUN, &packet)?;
        self.pending = true;
        Ok(false)
    }
    pub(super) fn prepare(&mut self, vm: &mut Vm, c: &Context) -> Check<Packet> {
        if self.web && self.seq == 0 {
            self.tid = c.identity[0];
            log(format_args!(
                "GLENDA:LINUX thread tid={} epoch={} tls={:#x}",
                self.tid, self.epoch, c.frame.tls
            ));
        }
        if !self.web && self.seq == 0 {
            let mut code = [0; 4096];
            vm.read(TEXT, &mut code, false)
                .map_err(|_| "remote code missing")?;
            if code != self.code
                || vm.protection(TEXT, PAGE) != Ok(5)
                || !vm.owns_data(DATA, 2 << 20)
            {
                return Err("remote code authority");
            }
            self.tid = c.identity[0];
            if self.tid <= 1 {
                return Err("remote tid");
            }
            log(format_args!(
                "GLENDA:REMOTE clone pid=1 tid={} epoch={} tls={:#x}",
                self.tid, self.epoch, c.frame.tls
            ));
        }
        if c.identity[0] != self.tid {
            return Err("remote thread changed");
        }
        self.seq = self.seq.checked_add(1).ok_or("remote sequence")?;
        let packet = self.packet(&c.frame);
        self.restore(&packet)?;
        Ok(packet)
    }
    fn wait(&self, hz: u64, exit: bool) -> Check<Option<Packet>> {
        let start = machine::ticks();
        while machine::ticks().wrapping_sub(start) < hz * 90 {
            if let Some(p) = self.receive(if exit { DRAINED } else { RUN })? {
                return Ok(Some(p));
            }
            if !exit && self.receive(EXIT)?.is_some() {
                return Ok(None);
            }
            core::hint::spin_loop();
        }
        Err("remote completion timeout")
    }
    pub fn finish(&mut self, hz: u64) -> Check<()> {
        if self.pending || self.seq == 0 {
            return Err("remote still live");
        }
        self.submit(RESULT, EXIT, &[0; 176])?;
        self.wait(hz, true)?;
        self.close(1)
    }
    pub(super) fn map(&self, vm: &mut Vm, file: &FilePermit) -> Check<()> {
        let root = vm.root();
        vm.map(TEXT, PAGE, 3, 0).map_err(|_| "remote text")?;
        vm.write(TEXT, &self.code, None)
            .map_err(|_| "remote image")?;
        vm.protect(TEXT, PAGE, 5, false).map_err(|_| "remote rx")?;
        vm.admit_file(root, DATA, file)
            .map_err(|_| "remote shared data")?;
        Ok(())
    }
    fn serve(&mut self, host: &Host, file: &FilePermit) -> Check<()> {
        let mut vm = host.vm.lock();
        let root = vm.root();
        self.map(&mut vm, file)?;
        vm.resume_root();
        log(format_args!("GLENDA:REMOTE executor epoch={}", self.epoch));
        while let Some(p) = self.wait(host.scale.hz(), false)? {
            self.seq = self.seq.checked_add(1).ok_or("remote sequence")?;
            if self.seq == 1 {
                self.tid = p[1]
            }
            let mut f = self.restore(&p)?;
            let start = machine::ticks();
            loop {
                machine::arm_timer(machine::ticks() + host.scale.hz() / 100)?;
                // SAFETY: exclusive boot CPU, approved RX and controlled RW mappings.
                let trap = unsafe { tasks::run(&mut f, root) };
                machine::stop_timer()?;
                match trap {
                    Trap::Syscall => break,
                    Trap::Timer if machine::ticks().wrapping_sub(start) < host.scale.hz() * 30 => {
                        continue;
                    }
                    _ => {
                        log(format_args!("remote stop pc={:#x} {trap:?}", f.pc));
                        return Err("remote trap");
                    }
                }
            }
            log(format_args!(
                "GLENDA:REMOTE syscall tid={} seq={} nr={}",
                self.tid,
                self.seq,
                f.regs[machine::NUMBER]
            ));
            self.submit(RUN, RESULT, &self.packet(&f))?;
        }
        vm.unmap(DATA, file.bytes).map_err(|_| "remote retire")?;
        self.submit(EXIT, DRAINED, &[0; 176])?;
        self.close(2)
    }
}
pub(super) fn begin(host: &Host) -> Check<bool> {
    let mut remote = host.remote.lock();
    let Some(r) = remote.as_mut() else {
        return Ok(false);
    };
    let file = host.approved_file.as_ref().ok_or("remote unbound")?;
    r.open(file)?;
    if file.node == 2 {
        r.serve(host, file)?;
        return Ok(true);
    }
    Ok(false)
}
