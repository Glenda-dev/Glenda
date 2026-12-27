//! Optional samples from completed execution permits, never from service time.
//! One bounded try per observation. A busy bucket or a fifth distinct pair in
//! that bucket loses a sample, not a permit. No logging until all CPUs join.
use super::Mutex;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(super) fn enabled(args: &str) -> Result<bool, &'static str> {
    let mut mode = None;
    for value in args
        .split_ascii_whitespace()
        .filter_map(|s| s.strip_prefix("glenda.native.overlap="))
    {
        if mode.is_some() {
            return Err("duplicate Native overlap setting");
        }
        mode = Some(match value {
            "on" => true,
            "off" => false,
            _ => return Err("invalid Native overlap setting"),
        });
    }
    Ok(mode.unwrap_or(false))
}

#[derive(Clone, Copy)]
pub(super) struct Run {
    pub(super) cpu: usize,
    pub(super) tid: u64,
    pub(super) start: u64,
    pub(super) end: u64,
}
pub(super) const EMPTY: Run = Run {
    cpu: 0,
    tid: 0,
    start: 0,
    end: 0,
};

impl Run {
    pub(super) fn overlap(self, other: Self) -> u64 {
        self.end
            .min(other.end)
            .saturating_sub(self.start.max(other.start))
    }
}

const BUCKETS: usize = 32;
type Bucket = [[Run; 2]; 4];
pub(super) struct Samples {
    buckets: [Mutex<Bucket>; BUCKETS],
    busy: AtomicU64,
    full: AtomicU64,
}

impl Samples {
    pub(super) const fn new() -> Self {
        Self {
            buckets: [const { Mutex::new([[EMPTY; 2]; 4]) }; BUCKETS],
            busy: AtomicU64::new(0),
            full: AtomicU64::new(0),
        }
    }

    pub(super) fn missed(&self) {
        self.busy.fetch_add(1, Relaxed);
    }

    pub(super) fn observe(&self, a: Run, b: Run) {
        let ticks = a.overlap(b);
        if ticks == 0 || a.cpu == b.cpu || a.tid == b.tid || a.tid == 0 || b.tid == 0 {
            return;
        }
        let (a, b) = if a.tid < b.tid { (a, b) } else { (b, a) };
        // Enumerate the strict lower triangle. Thus even a dense workload
        // with TIDs 1..16 fits. Logical IDs include the reuse generation.
        let key = (b.tid - 1).wrapping_mul(b.tid - 2) / 2;
        let key = key.wrapping_add(a.tid - 1);
        let Some(mut pairs) = self.buckets[key as usize % BUCKETS].try_lock() else {
            self.missed();
            return;
        };
        for pair in pairs.iter_mut() {
            let [x, y] = *pair;
            if x.tid == 0 || (x.tid == a.tid && y.tid == b.tid) {
                if ticks > x.overlap(y) {
                    *pair = [a, b];
                }
                return;
            }
        }
        self.full.fetch_add(1, Relaxed);
    }

    pub(super) fn visit(&self, mut emit: impl FnMut(Run, Run)) -> (usize, u64, u64) {
        let mut count = 0;
        for bucket in &self.buckets {
            let snapshot = *bucket.lock();
            for [a, b] in snapshot {
                if a.tid != 0 {
                    emit(a, b);
                    count += 1;
                }
            }
        }
        (count, self.busy.load(Relaxed), self.full.load(Relaxed))
    }
}

// A short syscall can overwrite a CPU's last interval before its peer
// returns from a longer computation. Keep bounded, completed observations
// for offline matching against application timestamps. No peer scans here.
// A worker can migrate on each timer interrupt. Four longest slices
// can all come from a single CPU, even if two workers traded CPUs.
pub(super) const SAMPLES_PER_SLOT: usize = 16;
pub(super) struct History<const N: usize>([Mutex<[Run; SAMPLES_PER_SLOT]>; N]);

impl<const N: usize> History<N> {
    pub(super) const fn new() -> Self {
        Self([const { Mutex::new([EMPTY; SAMPLES_PER_SLOT]) }; N])
    }

    pub(super) fn record(&self, r: Run) -> bool {
        if r.tid == 0 || r.end <= r.start {
            return true;
        }
        // Slot reuse has a new logical TID. Keep that identity in every
        // sample and let the verifier match full TIDs, not slot numbers.
        let Some(mut spans) = self.0[(r.tid as usize - 1) % N].try_lock() else {
            return false;
        };
        let shortest = spans.iter_mut().min_by_key(|s| s.end - s.start).unwrap();
        if r.end - r.start > shortest.end - shortest.start {
            *shortest = r;
        }
        true
    }

    pub(super) fn visit(&self, mut emit: impl FnMut(Run)) -> usize {
        let mut count = 0;
        for slot in &self.0 {
            let spans = *slot.lock();
            for span in spans {
                if span.tid != 0 {
                    emit(span);
                    count += 1;
                }
            }
        }
        count
    }
}
