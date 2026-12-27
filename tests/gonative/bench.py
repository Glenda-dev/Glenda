#!/usr/bin/env python3
"""Fixed-work locked Go workers. Report service throughput separately from CPU throughput."""
import argparse
from functools import cache
from itertools import combinations
import json
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from smp import (PLATFORMS, check, devices, firmware, firmware_paths, kernel_args,  # noqa: E402
                 qemu_command, schedule, sha)

SOURCE = Path(__file__).with_name("bench") / "main.go"
COUNTS = (1, 2, 4, 8)
PHASES = ("cpu", "json")
PART = r"slot=(\d+) tid=(\d+) ready=(\d+) begin=(\d+) end=(\d+) items=(\d+) sum=(\d+) bytes=(\d+)"
TOTAL = (r"workers=(\d+) items=(\d+) gate=(\d+) stop=(\d+) sum=(\d+) bytes=(\d+) "
         r"gc=(\d+) pause=(\d+) alloc=(\d+) timer=(\d+)")


@cache
def cpu_coefficients():
    # Propagate an affine map once. Apply it to each independent seed.
    a, b = 1, 0
    for i in range(1 << 16):
        a, b = 1664525*a & 0xffffffff, (1664525*b + 1013904223 + i) & 0xffffffff
    return a, b


@cache
def oracle(name, slot, n):
    jobs = range(slot, 128 if name == "cpu" else 1024, n)
    if name == "cpu":
        a, b = cpu_coefficients()
        return len(jobs), sum((a*(i+1)+b) & 0xffffffff for i in jobs), 0
    total = size = 0
    for i in jobs:
        value = (199 + i % 997) * (1 + i % 7)
        if i % 3 == 0:
            value -= value // 10
        total += value
        size += len(json.dumps(dict(id=i, item=f"sku-{i % 37}", total=value), separators=(",", ":")))
    return len(jobs), total, size


def fields(line, pattern):
    match = re.fullmatch(pattern, line)
    check(match, "malformed record: "+line)
    row = tuple(int(x, 0) for x in match.groups())
    check(all(0 <= x < 1 << 64 for x in row), "unsigned field overflow")
    return row


def phases(lines, n):
    records = [s for s in lines if s.startswith("GO_")]
    check(n in COUNTS and len(records) == 2*(n+1), "wrong workload size")
    result = {}
    for offset, name in enumerate(PHASES):
        base = offset*(n+1)
        rows = [fields(s, f"GO_PART phase={name} "+PART) for s in records[base:base+n]]
        workers, items, gate, stop, total, size, gc, pause, alloc, timer = fields(
            records[base+n], f"GO_BENCH phase={name} "+TOTAL)
        check(workers == n and len({r[1] for r in rows}) == n, "wrong worker topology")
        for i, (slot, tid, ready, begin, end, count, value, length) in enumerate(rows):
            check(i == slot and tid and 0 < ready <= gate <= begin < end <= stop, "invalid worker interval")
            check((count, value, length) == oracle(name, i, n), "wrong worker result")
        check((items, total, size) == oracle(name, 0, 1), "wrong fixed-work result")
        elapsed = stop - gate
        if name == "cpu":
            check(timer == 0 and stop == max(r[4] for r in rows), "wrong CPU window")
        else:
            cpu = result["cpu"]
            check(gate >= cpu["stop"] and gc > 0 and alloc >= size and
                  1_000_000 <= timer <= rows[0][4]-rows[0][3], "missing GC or timer progress")
            for worker, prior in zip(rows, cpu["workers"]):
                check(worker[1] == prior["tid"] and worker[2] >= prior["end"], "changed carrier")
        result[name] = dict(items=items, checksum=total, response_bytes=size, gate=gate, stop=stop,
                            elapsed_ns=elapsed, items_per_sec=items*10**9//elapsed, collections=gc,
                            pause_ns=pause, allocated=alloc, timer_window_ns=timer,
                            workers=[dict(tid=r[1], ready=r[2], begin=r[3], end=r[4],
                                          items=r[5], checksum=r[6], response_bytes=r[7]) for r in rows])
    return result


def witnesses(rows, one, carriers, n, work):
    # Reports are bounded samples. Never extrapolate concurrency from
    # coincident wall time or from two logical IDs alone.
    span = r"overlap=(\d+) a=(\d+),(\d+),(\d+),(\d+) b=(\d+),(\d+),(\d+),(\d+)"
    hz, *best = one("GLENDA:NATIVE_SMP ", r"hz=(\d+) "+span)
    check(hz > 0, "invalid frequency")
    intervals = set()

    def segment(cpu, tid, a, b):
        check(cpu < n and tid in carriers and a < b, "unknown execution segment")
        times = a*10**9//hz, b*10**9//hz
        intervals.add((cpu, tid, *times))
        return times

    def pair(duration, ca, ta, a, b, cb, tb, c, d):
        check(ta != tb and ca != cb and min(b, d)-max(a, c) == duration > 0, "bad execution overlap")
        return segment(ca, ta, a, b) + segment(cb, tb, c, d)

    pair(*best)
    count, busy, full = one("GLENDA:NATIVE_PAIRS ", r"count=(\d+) busy=(\d+) full=(\d+)")
    pairs = rows("GLENDA:NATIVE_PAIR ", span+r" a_ns=(\d+),(\d+) b_ns=(\d+),(\d+)")
    check(len(pairs) == count <= 128, "wrong pair count")
    seen = set()
    for p in pairs:
        key = p[2], p[6]
        check(key[0] < key[1] and key not in seen and pair(*p[:9]) == p[9:], "incorrect pair")
        seen.add(key)
    samples, = one("GLENDA:NATIVE_SPANS ", r"count=(\d+)")
    spans = rows("GLENDA:NATIVE_SPAN ",
                 r"cpu=(\d+) tid=(\d+) start=(\d+) end=(\d+) begin_ns=(\d+) end_ns=(\d+)")
    check(0 < samples == len(spans) == len(set(spans)) <= len(carriers)*16 and
          all(sum(s[1] == tid for s in spans) <= 16 for tid in carriers), "wrong span count")
    for s in spans:
        check(segment(*s[:4]) == s[4:], "wrong segment clock conversion")
    for stage in work.values():
        by_tid = {r["tid"]: r for r in stage["workers"]}
        clipped = [(cpu, tid, max(a, by_tid[tid]["begin"]), min(b, by_tid[tid]["end"]))
                   for cpu, tid, a, b in intervals if tid in by_tid]
        overlap = {}
        for (ca, ta, a, b), (cb, tb, c, d) in combinations(sorted(clipped), 2):
            length = min(b, d)-max(a, c)
            if ca != cb and ta != tb and length > 0:
                key = tuple(sorted((ta, tb)))
                overlap[key] = max(overlap.get(key, ()), (length, ta, tb, ca, cb))
        stage["worker_pairs"] = len(overlap)
        stage["longest_pair_ns"] = max(overlap.values())[0] if overlap else None
        stage["witnesses"] = [dict(ns=t, tids=[a, b], cpus=[ca, cb])
                              for t, a, b, ca, cb in sorted(overlap.values())]
    return dict(hz=hz, spans=samples, pairs=count, missed_busy=busy, missed_full=full)


def inspect(text, arch, n, mode):
    lines = text.splitlines()
    check(arch in PLATFORMS and type(n) is int and n in COUNTS and mode in ("gate", "local")
          and (n > 1 or mode == "gate"), "invalid topology")
    check(not any(re.search(r"GLENDA:(FAIL|FAULT|EXCEPTION|STOP_FAILED)|native fault|fatal error:|panic:", s)
                  for s in lines), "guest failure")

    def rows(prefix, pattern):
        return [fields(line[len(prefix):], pattern) for line in lines if line.startswith(prefix)]

    def one(prefix, pattern):
        found = rows(prefix, pattern)
        check(len(found) == 1, "expected one "+prefix)
        return found[0]

    one("GLENDA:CPU_INFO ", rf"started=\d+ online=\d+ total={n}")
    one("GLENDA:NATIVE machine=", rf"{PLATFORMS[arch][0]} GNA1=\d+ B2=0x[0-9a-f]+ entry=0x[0-9a-f]+ interpreter=false")
    one("GLENDA:PROCESS exit ", r"pid=1 status=0 wait=0")
    requests, = one("GLENDA:NATIVE EXIT ", r"status=0 requests=([1-9]\d*)")
    markers = ["GLENDA:NATIVE machine=", "GO_", "GLENDA:PROCESS exit ", "GLENDA:NATIVE EXIT "]
    check([p for s in lines for p in markers if s.startswith(p)] ==
          [markers[0], *([markers[1]]*(2*n+2)), *markers[2:]], "wrong execution order")
    work = phases(lines, n)
    prepared, started = {}, {1}
    init = next(i for i, line in enumerate(lines) if line.startswith("GLENDA:NATIVE machine="))
    exit_at = lines.index("GLENDA:PROCESS exit pid=1 status=0 wait=0")
    for i, line in enumerate(lines):
        if line.startswith("GLENDA:THREAD "):
            check(init < i < exit_at, "carrier outside process lifetime")
        if line.startswith("GLENDA:THREAD prepared "):
            tid, base, size, rx = fields(line, r"GLENDA:THREAD prepared tid=(\d+) stack=(0x[0-9a-f]+) size=(\d+) rx=(0x[0-9a-f]+)")
            check(1 < tid <= 64 and tid not in prepared and base > 0 and base % 16 == 0 and size >= 2048
                  and base+size < 1 << 64 and rx > 0 and rx % 4096 == 0 and
                  all(rx != other and (base+size <= a or b <= base)
                      for a, b, other in prepared.values()), "invalid carrier preparation")
            prepared[tid] = base, base+size, rx
        elif line.startswith("GLENDA:THREAD started "):
            tid, = fields(line, r"GLENDA:THREAD started tid=(\d+)")
            check(tid in prepared and tid not in started, "unexpected start")
            started.add(tid)
        elif line.startswith("GO_PART "):
            check(int(re.search(r" tid=(\d+)", line)[1]) in started, "unknown worker")
        else:
            check(not line.startswith("GLENDA:THREAD "), "unexpected thread termination")
    check(started == {1, *prepared}, "unfinished carrier preparation")
    result = dict(arch=arch, cpus=n, clock=mode, carriers=len(started), requests=requests, phases=work)
    if n == 1:
        check(not any(s.startswith(("GLENDA:NATIVE_CPU ", "GLENDA:NATIVE_SMP ", "GLENDA:NATIVE_SPAN",
                                     "GLENDA:NATIVE_PAIR", "GLENDA:NATIVE_GATE ", "GLENDA:NATIVE_CLOCK "))
                      for s in lines), "unexpected AP evidence")
        return result
    one("online=", rf"{n} boot_hwid=\d+")
    cpus = rows("GLENDA:NATIVE_CPU ", r"cpu=(\d+) calls=(\d+) timers=(\d+) idle=(\d+) ipi=(\d+)")
    gates = rows("GLENDA:NATIVE_GATE ", r"cpu=(\d+) entries=(\d+) wait=(\d+) hold=(\d+) max_wait=(\d+) max_hold=(\d+) batches=(\d+) requests=(\d+) peak=(\d+)")
    clocks = rows("GLENDA:NATIVE_CLOCK ", rf"cpu=(\d+) mode={mode} attempts=(\d+) local=(\d+) errors=(\d+) ticks=(\d+) gate=(\d+) wait=(\d+) hold=(\d+)")
    for data in (cpus, gates, clocks):
        check(sorted(r[0] for r in data) == list(range(n)), "incomplete CPU evidence")
    check(sum(r[7] for r in gates) == requests and sum(bool(r[1]) for r in cpus) >= 2, "lost work")
    check(all(not e and a == local+gate for _, a, local, e, ticks, gate, wait, hold in clocks) and
          (sum(r[2] for r in clocks) > 0) == (mode == "local"), "clock accounting")
    result.update(cpu_calls=[r[1] for r in sorted(cpus)], wait_ticks=sum(r[2] for r in gates),
                  hold_ticks=sum(r[3] for r in gates), evidence=witnesses(rows, one, started, n, work))
    return result


def read_log(path):
    m = re.fullmatch(r"([a-z0-9_]+)-([1248])-(gate|local)(?:-(\d+))?\.log", path.name)
    check(m, "expected ARCH-N-MODE[-ROUND].log")
    row = inspect(path.read_text(errors="replace"), m[1], int(m[2]), m[3])
    return dict(name=path.name, sha256=sha(path), **row)


def summarize(runs):
    groups = {}
    for row in runs:
        for phase, result in row["phases"].items():
            groups.setdefault((row["arch"], row["clock"], phase, row["cpus"]), []).append(result)
    out = []
    for (arch, mode, phase, n), group in sorted(groups.items()):
        times = [s["elapsed_ns"] for s in group]
        mid = median(times)
        base = [s["elapsed_ns"] for s in groups.get((arch, "gate", phase, 1), [])]
        out.append(dict(arch=arch, clock=mode, phase=phase, cpus=n, samples=len(group),
                        median_ns=mid, min_ns=min(times), max_ns=max(times),
                        items_per_sec=int(group[0]["items"] * 10**9 / mid),
                        vs_one_cpu=round(median(base) / mid, 4) if base else None,
                        runs_with_worker_overlap=sum(bool(s.get("worker_pairs")) for s in group),
                        median_gc_pause_ns=median(s["pause_ns"] for s in group)))
    return out


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(meta["source"] == sha(SOURCE) and re.fullmatch(r"[0-9a-f]{64}", meta["image"]), "changed probe")
    runs = [read_log(out / name) for _, _, _, name in schedule(meta)]
    check(len(list(out.glob("*.log"))) == len(runs), "unexpected logs")
    check(len({r["sha256"] for r in runs}) == len(runs), "duplicated measurement")
    return json.dumps(dict(inputs=meta, scaling=summarize(runs), runs=runs), indent=2) + "\n"


def capture(args):
    out, image = args.report, args.image.resolve()
    out.mkdir(parents=True)
    meta = dict(image=sha(image), source=sha(SOURCE), arches=args.arch, cpus=args.cpus,
                clock=args.clock, rounds=args.rounds,
                firmware={a: [sha(p) for p in firmware_paths(a)] for a in args.arch},
                qemu={a: sp.check_output(qemu_command(a)+["--version"], text=True).splitlines()[0]
                      for a in args.arch})
    (out / "inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
    failed = []
    with tempfile.TemporaryDirectory() as tmp:
        for arch, n, mode, name in schedule(meta):
            while int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]) <= (
                    args.min_memory_gib << 20):
                time.sleep(5)
            cmd = firmware(arch, image, Path(tmp), n) + devices(arch, None)
            cmd += kernel_args("glenda.native.overlap=on glenda.native.clock=" + mode)
            try:
                with (out / name).open("xb") as log:
                    sp.run(cmd, stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT, timeout=120, check=True)
                result = read_log(out / name)
                print(name, *(result["phases"][k]["elapsed_ns"] for k in PHASES), flush=True)
            except (RuntimeError, sp.SubprocessError) as error:
                failed.append(name)
                print(name, error, file=sys.stderr, flush=True)
    check(not failed, "failed runs: "+", ".join(failed))
    check(sha(image) == meta["image"], "changed image")
    (out / "summary.json").write_text(replay(out))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", nargs="+", choices=PLATFORMS, default=list(PLATFORMS))
    p.add_argument("--cpus", nargs="+", type=int, choices=COUNTS, default=list(COUNTS))
    p.add_argument("--clock", nargs="+", choices=("gate", "local"), default=["gate"])
    p.add_argument("--rounds", type=int, choices=range(1, 21), default=1)
    p.add_argument("--min-memory-gib", type=int, default=6)
    p.add_argument("--image", type=Path)
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument("--report", type=Path)
    g.add_argument("--replay", type=Path)
    g.add_argument("--inspect", type=Path, nargs="+")
    args = p.parse_args()
    if args.replay:
        summary = replay(args.replay)
        check(summary == (args.replay / "summary.json").read_text(), "modified evidence")
        print(summary, end="")
    elif args.inspect:
        runs = [read_log(f) for f in args.inspect]
        check(len({r["sha256"] for r in runs}) == len(runs), "duplicated measurement")
        print(json.dumps(dict(scaling=summarize(runs), runs=runs), indent=2))
    else:
        if not args.image:
            p.error("--report requires a bench --image")
        capture(args)
