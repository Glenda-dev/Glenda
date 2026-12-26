//! Serialized queue and request pins shared by the production gate
//! and the stand-alone EL2 integration test.
use super::Config;
use glenda_core::cspace::{BUSY, STALE};
use glenda_core::hypervisor::Leaf;
use glenda_core::hypervisor::{Loan, Vm};
use glenda_core::invoke::INVALID;
use glenda_core::invoke::{DENIED, RANGE};
type Check<T> = core::result::Result<T, i64>;
struct Queue {
    pages: Loan<6>,
    generation: u64,
    size: u64,
    used: u64,
    cursor: u16,
}
impl Queue {
    const fn empty() -> Self {
        Self {
            pages: Loan::empty(),
            generation: 0,
            size: 0,
            used: 0,
            cursor: 0,
        }
    }
}
pub struct Pins {
    status: Loan<1>,
    queues: [Queue; 6],
    root: u64,
    latest: u64,
    // At most 256 disjoint segments crossing at most 766 boundaries.
    data: Loan<1024>,
    queue: usize,
    missing: u64,
    submitted: bool,
    publication: u8,
    head: u64,
    posted: u64,
    completed: u64,
    resets: u64,
}
impl Pins {
    pub const fn new() -> Self {
        Self {
            status: Loan::empty(),
            queues: [const { Queue::empty() }; 6],
            root: 0,
            latest: 0,
            data: Loan::empty(),
            queue: 0,
            missing: 0,
            submitted: false,
            publication: 0,
            head: 0,
            posted: 0,
            completed: 0,
            resets: 0,
        }
    }
    #[allow(dead_code)]
    pub fn revoke(&mut self, root: u64, id: u64) -> bool {
        let mut hit = self.data.revoke(root, id);
        hit |= self.status.revoke(root, id);
        for q in &mut self.queues {
            hit |= q.pages.revoke(root, id)
        }
        hit
    }
    /// # Safety
    /// Only the root owner may pass this exact pinned Config and Vm.
    pub unsafe fn command(&mut self, vm: &mut Vm, cfg: Config, words: [u64; 8]) -> Check<()> {
        let [op, id, generation, a, b, c, d, pad] = words;
        if !matches!(id, 1 | 2 | 3 | 5 | 6) || generation == 0 || pad != 0 {
            return Err(INVALID);
        }
        let slot = (id - 1) as usize;
        let oid = vm.info()[0];
        let resolve = |gpa| {
            // SAFETY: the current host owns these tables until quiesce.
            unsafe { cfg.resolve(oid, gpa) }
                .map(|(leaf, _)| leaf)
                .map_err(|_| DENIED)
        };
        if self.root != 0 && self.root != oid {
            return Err(STALE);
        }
        if op == 1 {
            if self.data.active()
                || generation <= self.latest
                || self.queues[slot].pages.active()
                || !(2..=256).contains(&a)
                || !a.is_power_of_two()
                || b % 16 != 0
                || c % 2 != 0
                || d % 4 != 0
            {
                return Err(INVALID);
            }
            let mut q = Queue::empty();
            q.pages.acquire(vm, id, generation)?;
            for (gpa, bytes, write) in [
                (b, 16 * a, false),
                (c, 6 + 2 * a, false),
                (d, 6 + 8 * a, true),
            ] {
                let end = gpa.checked_add(bytes).ok_or(RANGE)?;
                if self.queues.iter().any(|o| o.pages.overlaps(gpa, end)) {
                    return Err(DENIED);
                }
                // SAFETY: stopped monitor holds the exact pinned root, checked
                // against the queue aperture before preparing its backing.
                unsafe { cfg.populate(vm, gpa, end) }.map_err(|_| DENIED)?;
                q.pages.append(vm, gpa, bytes, write, resolve)?;
            }
            q.size = a;
            q.used = d;
            q.generation = generation;
            self.queues[slot] = q;
            self.latest = generation;
            self.root = oid;
            return Ok(());
        }
        self.queues[slot].pages.current(oid, id, generation)?;
        if op == 6 {
            if self.data.active() || a | b | c | d != 0 {
                return Err(BUSY);
            }
            self.queues[slot].pages.release(oid, id, generation)?;
            self.resets += 1;
            return Ok(());
        }
        if op == 2 {
            let q = &self.queues[slot];
            if !(1..=q.size).contains(&a) || b >= q.size || c != u64::from(q.cursor) || d != 0 {
                return Err(INVALID);
            }
            self.data.acquire(vm, id, generation)?;
            self.queue = slot;
            self.missing = a;
            self.head = b;
            self.submitted = false;
            self.publication = 0;
            return Ok(());
        }
        if op != 5 {
            self.data.current(oid, id, generation)?;
        } else if !self.data.active() || self.queue != slot {
            return Err(STALE);
        }
        match op {
            3 if !self.submitted && self.missing != 0 && c <= 1 && d == 0 => {
                let end = a.checked_add(b).ok_or(RANGE)?;
                if self.queues.iter().any(|q| q.pages.overlaps(a, end)) {
                    return Err(DENIED);
                }
                // SAFETY: this synchronous request holds the same root pin.
                unsafe { cfg.populate(vm, a, end) }.map_err(|_| DENIED)?;
                // Completion status can survive revocation of a distinct
                // block data leaf. Keep its original map ID independently.
                if id == 3 && self.missing == 1 && c == 1 && b == 1 {
                    if self.data.overlaps(a, end) {
                        return Err(DENIED);
                    }
                    let mut status = Loan::empty();
                    status.acquire(vm, id, generation)?;
                    status.append(vm, a, b, true, resolve)?;
                    self.status = status;
                } else {
                    self.data.append(vm, a, b, c == 1, resolve)?;
                }
                self.missing -= 1;
            }
            4 if !self.submitted && self.missing == 0 && a | b | c | d == 0 => {
                self.submitted = true;
                self.posted += 1;
            }
            5 if a <= 1 && b | c | d == 0 => {
                if a == 1 {
                    if !self.submitted || self.publication != 10 {
                        return Err(INVALID);
                    }
                    let q = &mut self.queues[slot];
                    q.cursor = q.cursor.wrapping_add(1);
                    self.completed += 1;
                } else if self.publication != 0 {
                    return Err(BUSY);
                }
                if self.status.active() {
                    self.status.release(oid, id, generation)?
                }
                self.data.release(oid, id, generation)?;
                self.submitted = false;
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }

    pub fn check(&mut self, leaf: Leaf, gpa: u64, data: &[u8], write: bool) -> Check<()> {
        let bytes = data.len() as u64;
        if self.root != leaf.vm {
            return Err(STALE);
        }
        for (idx, q) in self.queues.iter().enumerate() {
            if !q.pages.overlaps(gpa, gpa + bytes) {
                continue;
            }
            q.pages.check(leaf, gpa, bytes, write)?;
            if write {
                if !self.submitted || self.queue != idx {
                    return Err(DENIED);
                }
                let slot = u64::from(q.cursor) & (q.size - 1);
                match (self.publication, bytes) {
                    (0, 4 | 8)
                        if gpa == q.used + 4 + 8 * slot
                            && u32::from_le_bytes(data[..4].try_into().unwrap()) as u64
                                == self.head =>
                    {
                        self.publication = bytes as u8
                    }
                    (4, 4) if gpa == q.used + 8 + 8 * slot => self.publication = 8,
                    (8, 2)
                        if gpa == q.used + 2
                            && u16::from_le_bytes(data.try_into().unwrap())
                                == q.cursor.wrapping_add(1) =>
                    {
                        self.publication = 10
                    }
                    _ => return Err(DENIED),
                }
            }
            return Ok(());
        }
        if !self.submitted || self.publication != 0 {
            return Err(DENIED);
        }
        if self.status.overlaps(gpa, gpa + bytes) {
            return self.status.check(leaf, gpa, bytes, write);
        }
        self.data.check(leaf, gpa, bytes, write)
    }
    pub fn drain(&mut self, root: u64) -> Result<[u64; 4], &'static str> {
        let p = self;
        if p.data.active() || p.status.active() || p.root != 0 && p.root != root {
            return Err("VM1 late pinned chain");
        }
        for (i, q) in p.queues.iter_mut().enumerate() {
            if q.pages.active() {
                q.pages
                    .release(root, i as u64 + 1, q.generation)
                    .map_err(|_| "VM1 late queue")?
            }
        }
        let counters = [p.latest, p.posted, p.completed, p.resets];
        p.root = 0;
        p.latest = 0;
        p.posted = 0;
        p.completed = 0;
        p.resets = 0;
        Ok(counters)
    }
}
