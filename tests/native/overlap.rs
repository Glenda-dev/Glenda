// rustc --edition 2024 --test tests/native/overlap.rs -o /tmp/native-overlap
#[path = "../../kernel/arch/src/user/application/threads/parallel/overlap.rs"]
mod overlap;
use overlap::{EMPTY, Run, Samples, enabled};

// Match the kernel spin::Mutex API using only the host standard library.
struct Mutex<T>(std::sync::Mutex<T>);
impl<T> Mutex<T> {
    const fn new(value: T) -> Self {
        Self(std::sync::Mutex::new(value))
    }
    fn try_lock(&self) -> Option<std::sync::MutexGuard<'_, T>> {
        self.0.try_lock().ok()
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, T> {
        self.0.lock().unwrap()
    }
}

#[test]
fn opt_in_only() {
    assert_eq!(enabled("glenda.native.queue=gate"), Ok(false));
    assert_eq!(enabled("glenda.native.overlap=off"), Ok(false));
    assert_eq!(enabled("a glenda.native.overlap=on b"), Ok(true));
    assert!(enabled("glenda.native.overlap=true").is_err());
    assert!(enabled("glenda.native.overlap=on glenda.native.overlap=off").is_err());
    assert!(std::mem::size_of::<Samples>() < 9 * 1024);
}

fn run(cpu: usize, tid: u64, start: u64, end: u64) -> Run {
    Run {
        cpu,
        tid,
        start,
        end,
    }
}

#[test]
fn distinct_workers_and_generations() {
    let s = Samples::new();
    let a = run(1, 1, 10, 20);
    let b = run(0, 4, 12, 25);
    s.observe(EMPTY, b);
    s.observe(a, run(1, 2, 12, 25));
    s.observe(a, run(0, 1, 11, 19));
    s.observe(a, run(0, 2, 20, 25));
    s.observe(a, run(0, 3, 15, 14));
    assert_eq!(s.visit(|_, _| panic!()), (0, 0, 0));
    s.observe(b, a);
    s.observe(run(2, 4, 18, 30), a);
    s.observe(run(3, 7, 2, 40), run(0, 3, 8, 35));
    s.observe(run(2, 65, 18, 30), b);
    let mut observed = Vec::new();
    let stats = s.visit(|x, y| observed.push((x.tid, y.tid, x.cpu, y.cpu, x.overlap(y))));
    observed.sort();
    assert_eq!(stats, (3, 0, 0));
    assert_eq!(
        observed,
        [(1, 4, 1, 0, 8), (3, 7, 0, 3, 27), (4, 65, 0, 2, 7)]
    );
}

#[test]
fn dense_and_full() {
    let s = Samples::new();
    for a in 1..16 {
        for b in a + 1..=16 {
            s.observe(run(1, a, 1, 5), run(0, b, 2, 10));
        }
    }
    assert_eq!(s.visit(|_, _| {}), (120, 0, 0));
    for i in 1..=16 {
        s.observe(run(1, i, 2, 6), run(0, 17, 4, 8));
    }
    assert_eq!(s.visit(|_, _| {}), (128, 0, 8));
}

#[test]
fn writers_do_not_tear_samples() {
    let s = Samples::new();
    std::thread::scope(|scope| {
        for cpu in 1..=4 {
            let s = &s;
            scope.spawn(move || {
                for n in 1..=1000 {
                    let t = n * 100;
                    s.observe(run(cpu, 1, t, t + n), run(0, 2, t, t + 1000));
                }
            });
        }
    });
    let (count, _, full) = s.visit(|a, b| {
        assert_eq!(a.start, b.start);
        assert_eq!(a.overlap(b), a.start / 100);
    });
    assert_eq!((count, full), (1, 0));
}

#[test]
fn long_computations_survive_short_calls_and_slot_reuse() {
    let history = overlap::History::<64>::new();
    assert!(std::mem::size_of_val(&history) < 34 * 1024);
    assert!(history.record(EMPTY));
    assert!(history.record(run(1, 2, 128, 25)));
    assert!(history.record(run(1, 2, 10, 20)));
    assert!(history.record(run(0, 3, 12, 24)));
    for start in 30..300 {
        assert!(history.record(run(0, 2, start, start + 1)));
    }
    assert!(history.record(run(1, 66, 400, 410)));
    let mut out = Vec::new();
    assert_eq!(history.visit(|r| out.push(r)), overlap::SAMPLES_PER_SLOT + 1);
    assert_eq!(out.iter().filter(|r| r.tid == 66).count(), 1);
    assert!(
        out.iter()
            .any(|a| a.tid == 2 && out.iter().any(|b| b.tid == 3 && a.overlap(*b) == 8))
    );
}
