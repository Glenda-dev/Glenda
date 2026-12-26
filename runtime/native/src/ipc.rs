use crate::{Boot, Error, u64_at};
use core::sync::atomic::{AtomicU64, Ordering, fence};

#[cfg(target_arch = "x86_64")]
const MACHINE: u64 = 62;
#[cfg(target_arch = "aarch64")]
const MACHINE: u64 = 183;
#[cfg(target_arch = "riscv64")]
const MACHINE: u64 = 243;
#[cfg(target_arch = "loongarch64")]
const MACHINE: u64 = 258;

unsafe extern "C" {
    fn glenda_invoke(h: u64, m: u64, p0: u64, p1: u64, p2: u64, p3: u64, out: *mut u64);
}

fn invoke(h: u64, m: u64, p: [u64; 4]) -> (i64, u64, u64) {
    let mut v = [0; 3];
    // SAFETY: invoke.S follows the C ABI and writes exactly three aligned words.
    unsafe { glenda_invoke(h, m, p[0], p[1], p[2], p[3], v.as_mut_ptr()) }
    (v[0] as i64, v[1], v[2])
}

#[derive(Debug)]
pub struct Reply {
    pub value: u64,
    pub length: usize,
    pub data: [u8; 64],
}

/// Thread-local, single outstanding request. A lost receipt leaves it sealed.
pub struct Client {
    rx: *const u8,
    tx: *mut u8,
    proxy: u64,
    thread: u64,
    space: u64,
    epoch: u64,
    slots: u64,
    sealed: bool,
}

impl Client {
    fn load(&self, offset: usize) -> u64 {
        // SAFETY: the lifetime contract of attach covers all aligned ring fields.
        unsafe { (*self.rx.add(offset).cast::<AtomicU64>()).load(Ordering::Acquire) }
    }

    /// # Safety
    /// The launcher must supply a valid core-owned RX/TX pair for this thread
    /// and exclusively delegate its producer and consumer until thread exit.
    /// Mappings must remain valid throughout use, including across Invoke.
    pub unsafe fn attach(proxy: u64, rx: usize) -> Result<Self, Error> {
        if proxy == 0 || rx == 0 || rx & 63 != 0 || rx.checked_add(384).is_none() {
            return Err(Error::Window);
        }
        let mut c = Self {
            rx: rx as _,
            tx: core::ptr::null_mut(),
            proxy,
            thread: 0,
            space: 0,
            epoch: 0,
            slots: 0,
            sealed: false,
        };
        let layout = c.load(8);
        let order = (layout >> 32) & 255;
        let shift = (layout >> 40) & 255;
        if c.load(0) != u64::from_le_bytes(*b"GQR1\x01\0\0\0")
            || layout as u32 != 256
            || !(3..=12).contains(&order)
            || !matches!(shift, 12 | 14 | 16)
            || layout >> 48 != MACHINE
            || c.load(256) != u64::from_le_bytes(*b"GST1\x01\0\0\0")
        {
            return Err(Error::Window);
        }
        c.slots = 1 << order;
        c.epoch = c.load(24);
        c.thread = c.load(264);
        c.space = c.load(272);
        let page = 1u64 << shift;
        let len = (2048 + 128 * c.slots).next_multiple_of(page);
        let tx = c.load(40);
        let rx = rx as u64;
        if tx == 0
            || (tx | rx) & (page - 1) != 0
            || tx.abs_diff(rx) < len
            || tx.max(rx).checked_add(len).is_none()
            || c.load(16) != len
            || c.load(48) != rx
            || c.epoch == 0
            || c.thread == 0
            || c.space == 0
            || c.load(56) == 0
            || c.load(288) == 0
            || c.load(296) != 0
            || c.load(328) != 0
            || c.load(376) != 0
            || c.load(200) != 0
            || c.load(64) != c.load(72)
            || c.load(72) != c.load(128)
        {
            return Err(Error::Window);
        }
        c.tx = tx as _;
        Ok(c)
    }
    pub fn clock(&self) -> Result<u64, Error> {
        match invoke(self.space, 0x407, [0; 4]) {
            (0, now, _) => Ok(now),
            (s, ..) => Err(Error::Kernel(s)),
        }
    }
    pub fn exit(self, code: u64) -> ! {
        invoke(self.thread, 0x526, [code, 0, 0, 0]);
        panic!("Exit returned")
    }

    fn ready(&self) -> Result<(), Error> {
        if self.sealed || self.load(24) != self.epoch || self.load(200) != 0 {
            return Err(Error::Window);
        }
        Ok(())
    }

    fn wait(&self, seq: u64) -> Result<(), Error> {
        while self.load(128) == seq {
            let notify = self.load(56);
            let (s, _, observed) = invoke(notify, 0x702, [0; 4]);
            if s != 0 {
                return Err(Error::InFlight(s));
            }
            if self.load(128) != seq {
                break;
            }
            let (s, ..) = invoke(notify, 0x703, [observed, 1, u64::MAX, 0]);
            if s != 0 {
                return Err(Error::InFlight(s));
            }
        }
        Ok(())
    }

    /// Submit one attachment-free B2 envelope. Only NotSubmitted proves rejection.
    /// # Safety
    /// The caller must own all referenced ranges for the operation's lifetime.
    /// On loss of a receipt, keep them quarantined until independent reconciliation.
    pub unsafe fn request(&mut self, method: u32, payload: &[u8]) -> Result<Reply, Error> {
        self.ready()?;
        if method == 0 || !(8..=64).contains(&payload.len()) || u64_at(payload, 0) == 0 {
            return Err(Error::Range);
        }
        let seq = self.load(64);
        let next = seq.checked_add(1).ok_or(Error::Exhausted)?;
        if self.load(72) != seq || self.load(128) != seq {
            return Err(Error::Window);
        }
        let offset = (2048 + 128 * (seq & (self.slots - 1))) as usize;
        let mut sq = [0u8; 128];
        sq[..8].copy_from_slice(&self.proxy.to_le_bytes());
        sq[8..16].copy_from_slice(&next.to_le_bytes());
        sq[40..44].copy_from_slice(&method.to_le_bytes());
        sq[44] = payload.len() as u8;
        sq[64..64 + payload.len()].copy_from_slice(payload);
        // SAFETY: exclusive producer, confirmed free slot inside validated TX.
        unsafe { core::ptr::copy_nonoverlapping(sq.as_ptr(), self.tx.add(offset), 128) }
        fence(Ordering::Release);
        self.sealed = true;
        match invoke(self.thread, 0x510, [self.epoch, seq, 1, 0]) {
            (0, 1, head) if head == next => (),
            (s, 0, _) if s != 0 => {
                self.sealed = false;
                return Err(Error::NotSubmitted(s));
            }
            _ => return Err(Error::Malformed),
        }
        self.wait(seq)?;
        if self.load(128) != next || self.load(24) != self.epoch {
            return Err(Error::Window);
        }
        // SAFETY: acquired tail covers this immutable CQ slot until Ack.
        let cq = unsafe { self.rx.add(offset).cast::<[u8; 128]>().read_volatile() };
        if u64_at(&cq, 0) != next
            || u64_at(&cq, 32) != next
            || u64_at(&cq, 40) > 64
            || u64_at(&cq, 48) != self.epoch
            || u64_at(&cq, 56) != 0
        {
            return Err(Error::Malformed);
        }
        fence(Ordering::Release);
        let (s, ack, _) = invoke(self.thread, 0x511, [self.epoch, next, 0, 0]);
        if s != 0 || ack != next {
            return Err(Error::InFlight(s));
        }
        self.sealed = false;
        let status = u64_at(&cq, 8) as i64;
        let business = u64_at(&cq, 16) as i64;
        if status != 0 {
            return Err(Error::Kernel(status));
        }
        if business != 0 {
            return Err(Error::Business(business));
        }
        Ok(Reply {
            value: u64_at(&cq, 24),
            length: cq[40] as usize,
            data: crate::word(&cq, 64),
        })
    }

    /// # Safety
    /// Hold exclusive write access to this initial heap range until completion.
    /// The name must still denote the authorized File in this execution.
    pub unsafe fn read(
        &mut self,
        boot: &Boot<'_>,
        name: &[u8],
        file_offset: u64,
        offset: u64,
        count: u32,
    ) -> Result<u32, Error> {
        let file = boot.handle(name, b"glenda.fs.File@1.0.0")?;
        let (heap, _, limit) = boot.heap();
        if count == 0
            || file_offset.checked_add(count as u64).is_none()
            || offset
                .checked_add(count as u64)
                .is_none_or(|end| end > limit)
        {
            return Err(Error::Range);
        }
        let mut b = [0; 36];
        b[..8].copy_from_slice(&file.to_le_bytes());
        b[8..16].copy_from_slice(&file_offset.to_le_bytes());
        b[16..20].copy_from_slice(&count.to_le_bytes());
        b[20..28].copy_from_slice(&heap.to_le_bytes());
        b[28..].copy_from_slice(&offset.to_le_bytes());
        // SAFETY: the only out range is checked above and reserved by the caller.
        let r = unsafe { self.request(1, &b) }?;
        if r.length != 0 || r.value > count as u64 {
            return Err(Error::Malformed);
        }
        Ok(r.value as u32)
    }
}

impl Client {
    /// Pause at a registered ReadClock boundary with an empty B2 queue.
    /// Reload this thread's local binding before another application call.
    ///
    /// # Safety
    /// `page` is the stable VA of a trusted GUB1 page on both nodes.
    /// Its RX/TX mappings must satisfy attach's lifetime contract. No
    /// other local references or in-flight operations may cross the point.
    pub unsafe fn checkpoint(&mut self, page: usize) -> Result<u64, Error> {
        unsafe extern "C" {
            fn glenda_safepoint(h: u64, m: u64, a: u64, b: u64, c: u64, d: u64) -> i64;
        }
        if page == 0 || page & 4095 != 0 || page.checked_add(64).is_none() {
            return Err(Error::Window);
        }
        let binding = || {
            // SAFETY: the trusted local view is stable while this thread runs.
            let w = unsafe { (page as *const [u64; 8]).read_volatile() };
            if w[0] != u64::from_le_bytes(*b"GUB1\x01\0\0\0") || w[1] != 64 || w[2..].contains(&0) {
                return Err(Error::Window);
            }
            Ok(w)
        };
        self.ready()?;
        let old = binding()?;
        if old[4] != self.proxy
            || old[5] != self.rx as u64
            || old[6] != self.epoch
            || self.load(64) != self.load(72)
            || self.load(72) != self.load(128)
        {
            return Err(Error::Window);
        }
        self.sealed = true;
        // SAFETY: C ABI, arguments and status match Invoke 0407.
        let status = unsafe { glenda_safepoint(self.space, 0x407, 0, 0, 0, 0) };
        let new = binding()?;
        // SAFETY: the new page belongs to this logical thread and is
        // installed before first release. Never dereference the old ring.
        let local = unsafe { Self::attach(new[4], new[5] as usize) }?;
        if new[6] != local.epoch
            || old[2] != new[2]
            || old[7] != new[7]
            || new[3] < old[3]
            || new[3] - old[3] > 1
            || new[3] != old[3] && new[6] == old[6]
        {
            return Err(Error::Window);
        }
        *self = local;
        if status != 0 {
            return Err(Error::Kernel(status));
        }
        Ok(new[3])
    }
}
