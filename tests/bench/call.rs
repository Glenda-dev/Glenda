//! Linux host benchmark of the real sequential IPC state machine.
#![cfg_attr(test, feature(test))]
#![forbid(unsafe_code)]
use glenda_core::{
    cspace::{AGAIN, Space},
    invoke::Reply,
    ipc::{Accept, AcceptCall, CallTarget, Caller, Channel, Control, Receiver, Record},
};
use std::hint::black_box;

const ARGS: [u64; 4] = [7, 11, 22, 33];
const CALLER: Caller = Caller {
    thread_oid: 51,
    exec_gen: 6,
    address_oid: 79,
};
const SEND: u64 = 1 << 10;
const RECV: u64 = 1 << 11;
const COOKIE: u64 = 33;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Short,
    Call,
    Fallback,
    Queue,
    PreTake,
}
use Mode::*;

struct Endpoint<'a> {
    q: Channel<'a, 16, 16>,
    rx: Space<4>,
    out: Control,
    regs: [u64; 6],
    short: Option<Accept>,
    call: Option<AcceptCall>,
    cpu: u32,
    mode: Mode,
}
fn receiver(rx: &Space<4>) -> Receiver<'_, 4> {
    Receiver {
        space: rx,
        h: 1,
        principal: 6,
        instance: 1,
    }
}
fn word(b: &[u8], p: usize) -> u64 {
    u64::from_le_bytes(b[p..p + 8].try_into().unwrap())
}

fn fixture<T>(mode: Mode, cpu: u32, f: impl FnOnce(Endpoint<'_>) -> T) -> T {
    let mut tx = Space::new(42);
    tx.install(1, 7, 6, SEND, false).unwrap();
    let mut rx = Space::new(42);
    rx.install(1, 7, 6, RECV, false).unwrap();
    let mut manager = Space::<4>::new(42);
    manager.install(1, 7, 6, 16 | 1 << 15, false).unwrap();
    manager.install(2, 9, 4, 1 << 15, false).unwrap();
    let mut id = 0;
    let mut q = Channel::new(&mut tx, 5, 7, 1, &mut id, 16, 8).unwrap();
    assert_eq!(
        q.bind_receiver(&manager, 1, 2, 9, &mut rx),
        Ok(Reply(0, 1, 0))
    );
    f(Endpoint {
        q,
        rx,
        out: [0xa5; 1024],
        regs: [0; 6],
        short: None,
        call: None,
        cpu,
        mode,
    })
}
fn request([op, a, b, c]: [u64; 4]) -> Record {
    let mut s = [0; 128];
    s[0] = 1;
    s[8..16].copy_from_slice(&COOKIE.to_le_bytes());
    s[40..44].copy_from_slice(&u32::try_from(op).unwrap().to_le_bytes());
    s[44] = 24;
    for (i, arg) in [a, b, c].into_iter().enumerate() {
        s[64 + 8 * i..72 + 8 * i].copy_from_slice(&arg.to_le_bytes());
    }
    s
}
impl Endpoint<'_> {
    fn arm(&mut self) {
        let r = receiver(&self.rx);
        match self.mode {
            Short => self.short = Some(self.q.accept(r, self.cpu.into(), u64::MAX, 1).unwrap()),
            Call => self.call = Some(self.q.accept_call(r, u64::MAX, 1).unwrap()),
            // Register a host-side waiting receiver only after an empty 0601.
            PreTake => assert_eq!(self.q.take(r, 1, 1, &mut self.out), Err(AGAIN)),
            _ => (),
        }
    }
    fn send(&mut self, seq: u64) {
        let args = black_box(ARGS);
        let r = receiver(&self.rx);
        match self.mode {
            Short => {
                // Short's fourth word is a cookie. Only the two small operands of
                // this benchmark can share a word; arbitrary u64 arguments cannot.
                let [op, a, b, c] = args;
                assert!((b | c) <= u32::MAX as u64);
                self.regs = self
                    .q
                    .short(
                        1,
                        [op, a, b | (c << 32), COOKIE],
                        self.cpu.into(),
                        2,
                        r,
                        self.short.take().unwrap(),
                    )
                    .unwrap();
            }
            Call => {
                let token = self.call.take().unwrap();
                let d = self
                    .q
                    .call(
                        1,
                        args,
                        CALLER,
                        2,
                        &mut [CallTarget {
                            token,
                            receiver: r,
                            cpu: self.cpu,
                            until: u64::MAX,
                            output: &mut self.out,
                        }],
                    )
                    .unwrap();
                assert_eq!(
                    (d.token, d.cpu, d.registers),
                    (token, self.cpu, Reply(0, seq + 1, 7))
                );
            }
            Queue | PreTake | Fallback => {
                if self.mode == Fallback {
                    let cursors = self.q.cursors();
                    assert_eq!(self.q.call::<4>(1, args, CALLER, 2, &mut []), Err(AGAIN));
                    assert_eq!(self.q.cursors(), cursors);
                }
                let sq = black_box(request(args));
                assert_eq!(self.q.submit(1, seq, 1, 2, |_| sq), Reply(0, 1, seq + 1));
                if self.mode == PreTake {
                    self.take();
                }
            }
        }
    }
    fn take(&mut self) {
        assert_eq!(
            self.q.take(receiver(&self.rx), 1, 3, &mut self.out),
            Ok(Reply(0, 1, 0))
        );
    }
    fn decode(&mut self, seq: u64) -> u64 {
        let id = seq + 1;
        let args = match self.mode {
            Short => {
                let [status, tag, reply, op, a, bc] = black_box(self.regs);
                assert_eq!([status, tag, reply], [0, 0, id]);
                [op, a, bc & 0xffff_ffff, bc >> 32]
            }
            Call => {
                let b = black_box(&self.out);
                assert_eq!(&b[..15], b"GIC1\x01\0\0\0\x15\x06\0\0\x80\0\x01");
                assert_eq!(
                    std::array::from_fn(|i| word(b, 32 + 8 * i)),
                    [id, 0, 5, 42, 51, 6, 79, 1]
                );
                std::array::from_fn(|i| word(b, 96 + 8 * i))
            }
            Queue | PreTake | Fallback => {
                if self.mode != PreTake {
                    self.take();
                }
                let b = black_box(&self.out);
                assert_eq!(&b[..15], b"GIC1\x01\0\0\0\x01\x06\0\0\xa0\0\x01");
                assert_eq!(
                    [
                        word(b, 32),
                        word(b, 40),
                        word(b, 56),
                        word(b, 72),
                        word(b, 80)
                    ],
                    [id, 0, 5, 24, 42]
                );
                [word(b, 64), word(b, 96), word(b, 104), word(b, 112)]
            }
        };
        assert_eq!(args, ARGS);
        let [_, a, b, c] = black_box(args);
        a + b + c
    }
    fn reply(&mut self, seq: u64, sum: u64) {
        self.q
            .reply(receiver(&self.rx), seq + 1, 0, sum, 0, None)
            .unwrap()
    }
    fn finish(&mut self, seq: u64) {
        match self.mode {
            Short => assert_eq!(self.q.resume_short(), Ok(Reply(0, 0, 66))),
            Call => assert_eq!(self.q.resume_call(CALLER), Ok(Reply(0, 0, 66))),
            Queue | PreTake | Fallback => {
                let cq = black_box(self.q.completion(seq).unwrap());
                assert_eq!(
                    [
                        word(cq, 0),
                        word(cq, 8),
                        word(cq, 16),
                        word(cq, 24),
                        word(cq, 32),
                        word(cq, 40),
                        word(cq, 48)
                    ],
                    [COOKIE, 0, 0, 66, seq + 1, 0, 1]
                );
                assert_eq!(self.q.ack(1, seq + 1), Ok(Reply(0, seq + 1, seq + 1)));
            }
        }
        let n = if matches!(self.mode, Short | Call) {
            0
        } else {
            seq + 1
        };
        assert_eq!(self.q.cursors(), (n, n, n, n + 1));
    }
}
#[cfg(test)]
mod micro {
    extern crate test;
    use super::*;
    use test::Bencher;
    fn run(b: &mut Bencher, m: Mode) {
        fixture(m, 0, |mut ep| {
            let mut seq = 0;
            b.iter(|| {
                ep.arm();
                ep.send(seq);
                let sum = ep.decode(seq);
                ep.reply(seq, sum);
                ep.finish(seq);
                seq += 1;
            });
        });
    }
    #[bench]
    fn short(b: &mut Bencher) {
        run(b, Short)
    }
    #[bench]
    fn call(b: &mut Bencher) {
        run(b, Call)
    }
    #[bench]
    fn fallback(b: &mut Bencher) {
        run(b, Fallback)
    }
    #[bench]
    fn queue(b: &mut Bencher) {
        run(b, Queue)
    }
    #[bench]
    fn pre_take(b: &mut Bencher) {
        run(b, PreTake)
    }
    #[bench]
    fn lookup_pair(b: &mut Bencher) {
        let mut tx = Space::<16>::new(42);
        let mut rx = Space::<4>::new(42);
        tx.install(1, 7, 6, SEND, false).unwrap();
        rx.install(1, 7, 6, RECV, false).unwrap();
        b.iter(|| {
            let a = black_box(&tx).lookup(1).unwrap();
            let z = black_box(&rx).lookup(1).unwrap();
            assert_eq!(
                (a.oid, a.ty, a.rights, z.oid, z.ty, z.rights),
                (7, 6, SEND, 7, 6, RECV)
            );
        });
    }
    #[bench]
    fn lease(b: &mut Bencher) {
        let mut tx = Space::<16>::new(42);
        tx.install(1, 7, 6, SEND, false).unwrap();
        b.iter(|| {
            let id = black_box(&mut tx).admit(1, SEND).unwrap();
            black_box(&mut tx).complete(id).unwrap()
        });
    }
    #[bench]
    fn check_flight(b: &mut Bencher) {
        fixture(Call, 0, |mut ep| {
            ep.arm();
            ep.send(0);
            b.iter(|| {
                assert_eq!(
                    black_box(&ep.q).check(receiver(&ep.rx), 1, 3),
                    Ok(Reply(0, 0, u64::MAX))
                );
            });
            let sum = ep.decode(0);
            ep.reply(0, sum);
            ep.finish(0);
        });
    }
    #[bench]
    fn miss(b: &mut Bencher) {
        fixture(Fallback, 0, |mut ep| {
            b.iter(|| {
                assert_eq!(
                    black_box(&mut ep.q).call::<4>(1, ARGS, CALLER, 2, &mut []),
                    Err(AGAIN)
                )
            })
        });
    }
    #[bench]
    fn copy_record(b: &mut Bencher) {
        let mut dst = [0u8; 128];
        let src = [42u8; 128];
        b.iter(|| {
            black_box(&mut dst).copy_from_slice(black_box(&src));
            black_box(&dst);
        });
    }
    #[bench]
    fn clear_control_and_copy(b: &mut Bencher) {
        let mut dst = [0u8; 1024];
        let src = [42u8; 96];
        b.iter(|| {
            let dst = black_box(&mut dst);
            dst.fill(0);
            dst[32..128].copy_from_slice(black_box(&src));
            black_box(dst);
        });
    }
    #[bench]
    fn clock_pair(b: &mut Bencher) {
        b.iter(|| std::time::Instant::now().elapsed());
    }
}

#[cfg(not(test))]
mod host {
    use super::*;
    use std::{
        fs,
        io::{self, Write},
        process::Command,
        sync::{Condvar, Mutex},
        thread,
        time::Instant,
    };

    fn check(cpu: u32) {
        let status = fs::read_to_string("/proc/thread-self/status").unwrap();
        let allowed = status
            .lines()
            .find_map(|s| s.strip_prefix("Cpus_allowed_list:"))
            .unwrap();
        assert_eq!(allowed.trim(), cpu.to_string());
    }
    fn pin(cpu: u32) {
        let path = fs::read_link("/proc/thread-self").unwrap();
        let task = path.file_name().unwrap();
        let result = Command::new("taskset")
            .arg("-pc")
            .arg(cpu.to_string())
            .arg(task)
            .output()
            .unwrap();
        assert!(result.status.success());
        check(cpu);
    }

    #[derive(PartialEq, Eq)]
    enum Phase {
        Rearm,
        Ready,
        Sent,
        Done,
    }
    use Phase::*;
    struct State<'a> {
        ep: Endpoint<'a>,
        phase: Phase,
        times: [Instant; 10],
    }

    // With the mutex held throughout notify_one(), its duration and the
    // following handoff interval are disjoint even on two CPUs.
    fn ping(ep: Endpoint<'_>, cpu: u32, peer: u32, warm: u64, count: u64) {
        let lock = Mutex::new(State {
            ep,
            phase: Rearm,
            times: [Instant::now(); 10],
        });
        let cv = Condvar::new();
        let mut rows = Vec::with_capacity(count as usize);
        let mut start = None;
        let mut elapsed = 0;
        thread::scope(|s| {
            s.spawn(|| {
                pin(peer);
                let mut g = lock.lock().unwrap();
                for seq in 0..warm + count {
                    g = cv.wait_while(g, |g| g.phase != Rearm).unwrap();
                    g.times[0] = Instant::now();
                    g.ep.arm();
                    g.times[1] = Instant::now();
                    g.phase = Ready;
                    cv.notify_one();
                    g = cv.wait_while(g, |g| g.phase != Sent).unwrap();
                    g.times[4] = Instant::now();
                    let sum = g.ep.decode(seq);
                    g.times[5] = Instant::now();
                    g.ep.reply(seq, sum);
                    g.phase = Done;
                    g.times[6] = Instant::now();
                    cv.notify_one();
                    g.times[7] = Instant::now();
                }
                // The last reply must release the mutex before checking affinity.
                drop(g);
                check(peer);
            });
            let mut g = lock.lock().unwrap();
            for seq in 0..warm + count {
                g = cv.wait_while(g, |g| g.phase != Ready).unwrap();
                let begin = Instant::now();
                g.ep.send(seq);
                g.phase = Sent;
                g.times[2] = Instant::now();
                cv.notify_one();
                g.times[3] = Instant::now();
                g = cv.wait_while(g, |g| g.phase != Done).unwrap();
                g.times[8] = Instant::now();
                g.ep.finish(seq);
                g.times[9] = Instant::now();
                if seq >= warm {
                    start.get_or_insert(begin);
                    rows.push((begin, g.times));
                }
                if seq + 1 == warm + count {
                    elapsed = g.times[9].duration_since(start.unwrap()).as_nanos();
                }
                g.phase = Rearm;
                cv.notify_one();
            }
        });
        check(cpu);
        let mut out = io::BufWriter::new(io::stdout().lock());
        writeln!(out, "{elapsed}").unwrap();
        for (begin, t) in rows {
            let ns = |a: Instant, b: Instant| b.checked_duration_since(a).unwrap().as_nanos();
            write!(out, "{} {}", ns(t[0], t[1]), ns(begin, t[2])).unwrap();
            for w in t[2..].windows(2) {
                write!(out, " {}", ns(w[0], w[1])).unwrap();
            }
            writeln!(out, " {}", ns(begin, t[9])).unwrap();
        }
        out.flush().unwrap();
    }
    pub fn main() {
        let mut args = std::env::args().skip(1);
        let mode = match args.next().as_deref() {
            Some("short") => Short,
            Some("call") => Call,
            Some("fallback") => Fallback,
            Some("queue") => Queue,
            Some("pre_take") => PreTake,
            _ => panic!("mode"),
        };
        let cpu = args.next().unwrap().parse().unwrap();
        let peer = args.next().unwrap().parse().unwrap();
        let warm = args.next().unwrap().parse().unwrap();
        let count = args.next().unwrap().parse().unwrap();
        assert!(args.next().is_none() && count > 0 && (mode != Short || cpu == peer));
        check(cpu);
        fixture(mode, peer, |ep| ping(ep, cpu, peer, warm, count));
    }
}
#[cfg(not(test))]
fn main() {
    host::main()
}
